//! A project owns one observer. Each terminal, editor or hook owns a separate lease.
//! Only the launching CLI supplies the worker's configuration and executable environment.
use super::*;
use std::io::Read;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::SystemTime,
};

mod graph;
pub(crate) use graph::cached;
mod worker;
pub use worker::serve;

#[derive(serde::Serialize, Deserialize, Clone)]
struct Lease {
    kind: String,
    pid: Option<i32>,
    languages: Vec<String>,
    #[serde(default)]
    idle_timeout: BTreeMap<String, u64>,
    seconds: Option<u64>,
    token: u64,
}
#[derive(Default, serde::Serialize, Deserialize)]
struct State {
    pid: u32,
    #[serde(default)]
    idle_timeout: BTreeMap<String, u64>,
    clients: BTreeMap<String, Lease>,
    servers: BTreeMap<String, String>,
    #[serde(default)]
    workspace_errors: BTreeMap<String, BTreeMap<PathBuf, String>>,
    #[serde(default)]
    workspace_count: usize,
    #[serde(default)]
    degraded: Vec<String>,
    errors: BTreeMap<String, String>,
    revision: u64,
    updated: usize,
    partial: bool,
    failed: bool,
}

impl State {
    fn watches(&self, lang: &str) -> bool {
        self.pid != 0
            && !self.failed
            && !self.errors.contains_key(lang)
            && !self.degraded.iter().any(|l| l == lang)
            && self.servers.contains_key(lang)
            && self
                .clients
                .values()
                .any(|lease| lease.languages.iter().any(|l| l == lang))
    }
    fn effective(&self, options: &settings::Options) -> analysis::Policies {
        let mut modes = options.policies.clone();
        for (lang, mode) in &mut modes {
            if *mode != analysis::Policy::Native && self.errors.contains_key(lang) {
                *mode = analysis::Policy::Syntax;
            } else if *mode == analysis::Policy::Indexed
                && options.dynamic_fallback.get(lang) == Some(&true)
                && !self.watches(lang)
            {
                *mode = if options
                    .native
                    .get(lang)
                    .is_some_and(|v| v.backend == analysis::Backend::Native)
                {
                    if crate::native::binary(lang).is_some() {
                        analysis::Policy::Native
                    } else {
                        analysis::Policy::Syntax
                    }
                } else {
                    analysis::Policy::Dynamic
                };
            }
        }
        modes
    }
}

// Only an owner holding the project lock can vouch for a published state.
// An idle language server still has an active file monitor.
pub(crate) fn query_policies(
    base: &Path,
    options: &settings::Options,
) -> Result<analysis::Policies> {
    if options
        .policies
        .values()
        .all(|m| *m == analysis::Policy::Syntax)
    {
        return Ok(options.policies.clone());
    }
    Ok(read_watcher(base)?.effective(options))
}

pub(crate) fn diagnostics(
    base: &Path,
    options: &settings::Options,
) -> Result<(bool, analysis::Policies)> {
    let state = read_watcher(base)?;
    Ok((state.pid != 0 && !state.failed, state.effective(options)))
}

fn read_watcher(base: &Path) -> Result<State> {
    let Some(dir) = Index::existing_session_dir(base)? else {
        return Ok(State::default());
    };
    let state = match File::options()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(dir.join("watch-owner"))
    {
        Ok(owner) if locked(&owner)? => {
            read::<State>(&dir.join("session-state")).unwrap_or_default()
        }
        Ok(_) => State::default(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => State::default(),
        Err(e) => return Err(e.into()),
    };
    Ok(state)
}

fn scope() -> u64 {
    let mut h = xxhash_rust::xxh3::Xxh3::new();
    std::env::var_os("CODEGRAPH_SESSION")
        .filter(|s| !s.is_empty())
        .or_else(|| std::env::var_os("CODEX_THREAD_ID"))
        .hash(&mut h);
    h.finish()
}
fn path(dir: &Path, id: &str) -> PathBuf {
    dir.join(format!("client-{id}"))
}
fn save(dir: &Path, file: &Path, value: &impl serde::Serialize) -> Result<()> {
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    serde_json::to_writer(&mut tmp, value)?;
    tmp.persist(file)?;
    Ok(())
}
fn read<T: serde::de::DeserializeOwned>(file: &Path) -> Result<T> {
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(file)?;
    ensure!(file.metadata()?.is_file(), "invalid session state");
    Ok(serde_json::from_reader(BufReader::new(file.take(1 << 20)))?)
}
pub(crate) fn gate(base: &Path) -> Result<File> {
    let file = watch_file(base, "watch-start")?;
    file.lock()?;
    Ok(file)
}
fn hook_id() -> String {
    format!("hook-{:016x}", scope())
}
fn local_id() -> String {
    terminal_session().map_or_else(
        || format!("idle-{:016x}", scope()),
        |id| format!("terminal-{id}"),
    )
}
fn touch_client(dir: &Path, id: &str) {
    if let Ok(file) = fs::OpenOptions::new()
        .write(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path(dir, id))
        && file.metadata().is_ok_and(|m| m.is_file() && m.nlink() == 1)
    {
        let _ = file.set_modified(SystemTime::now());
    }
}

pub fn touch(base: &Path) {
    if let Ok(Some(_)) = Index::existing_cache_dir(base)
        && let Ok(dir) = Index::session_dir(base)
    {
        for id in [hook_id(), local_id()] {
            touch_client(&dir, &id);
        }
    }
}

fn service(root: &Path, lang: &str, cmd: &[String]) -> Setup {
    Setup {
        root: root.into(),
        lang: lang.into(),
        cmd: cmd.to_vec(),
        terminal: None,
        idle: 0,
    }
}
pub fn query(
    root: &Path,
    lang: &str,
    cmd: &[String],
    args: &Args,
) -> Option<Result<query::Report>> {
    let target = service(root, lang, cmd);
    if !running(&target) {
        return None;
    }
    let (reply, _) = submit(&target, args).ok()?;
    Some(
        reply
            .map(|batch| batch.finish(args, lang))
            .map_err(anyhow::Error::msg),
    )
}

fn clients(dir: &Path) -> Result<Vec<(String, Lease)>> {
    let mut result = vec![];
    for ent in fs::read_dir(dir)? {
        let ent = ent?;
        let name = ent.file_name();
        if let Some(id) = name.to_str().and_then(|s| s.strip_prefix("client-"))
            && ent.file_type()?.is_file()
            && let Ok(lease) = read::<Lease>(&ent.path())
        {
            result.push((id.to_owned(), lease));
        }
    }
    Ok(result)
}
fn launch(args: &Args) -> Result<()> {
    let mut cmd = Command::new(std::env::current_exe()?);
    // SAFETY: setsid is async-signal-safe. No client's terminal owns this process.
    unsafe {
        cmd.pre_exec(|| {
            if libc::setsid() < 0 {
                Err(std::io::Error::last_os_error())
            } else {
                Ok(())
            }
        });
    }
    let mut child = cmd
        .arg("--project-worker")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    serde_json::to_writer(child.stdin.take().context("missing worker pipe")?, args)?;
    let mut line = String::new();
    BufReader::new(child.stdout.take().context("missing handshake")?).read_line(&mut line)?;
    thread::spawn(move || {
        let _ = child.wait();
    });
    ensure!(line.trim() == "ready", "project worker failed to start");
    Ok(())
}
// Never attach a new client to a worker with different launch privileges or tools.
fn signature(args: &Args) -> Result<u64> {
    let mut hash = xxhash_rust::xxh3::Xxh3::new();
    let exe = std::env::current_exe()?;
    (exe.metadata()?.modified()?, exe).hash(&mut hash);
    args.config
        .as_ref()
        .map(fs::canonicalize)
        .transpose()?
        .hash(&mut hash);
    std::env::temp_dir().hash(&mut hash);
    std::env::var_os("HOME").hash(&mut hash);
    std::env::var_os("CODEX_SANDBOX_NETWORK_DISABLED").hash(&mut hash);
    workspace::hash_environment(&mut hash);
    #[cfg(feature = "dart-native")]
    crate::native::hash_dart_tools(&mut hash);
    args.parent_workspace.hash(&mut hash);
    let base = args.root.as_deref().context("missing project")?;
    let cfg = Config::load(base, args.config.as_deref())?;
    for program in [
        #[cfg(feature = "swift-lsp")]
        cfg.swift.command.first(),
        cfg.typescript.as_ref().and_then(|cmd| cmd.first()),
    ]
    .into_iter()
    .chain(cfg.commands.values().map(|cmd| cmd.first()))
    {
        workspace::hash_search_path(&mut hash, program.map_or("tsc", String::as_str));
    }
    Ok(hash.finish())
}

fn register(
    base: &Path,
    args: &Args,
    languages: BTreeSet<String>,
    idle: u64,
) -> Result<(String, File)> {
    let _gate = gate(base)?;
    let owner = watch_file(base, "watch-owner")?;
    let dir = Index::session_dir(base)?;
    let running = locked(&owner)?;
    let key = dir.join("session-key");
    let identity = signature(args)?;
    if running {
        ensure!(
            read::<u64>(&key)? == identity,
            "different project environment or configuration, use stop --all before restarting"
        );
    } else {
        save(&dir, &key, &identity)?;
        for (id, _) in clients(&dir)? {
            fs::remove_file(path(&dir, &id))?;
        }
        let _ = fs::remove_file(dir.join("session-state"));
    }
    let (id, kind, pid, seconds) = if args.foreground {
        let pid = std::process::id() as i32;
        (format!("editor-{pid}"), "editor", Some(pid), None)
    } else if args.detach {
        (hook_id(), "hook", None, Some(args.hook_minutes * 60))
    } else if let Some(tty) = terminal_session() {
        (local_id(), "terminal", Some(tty), None)
    } else {
        (local_id(), "idle", None, Some(idle))
    };
    let lease = Lease {
        kind: kind.into(),
        pid,
        seconds,
        idle_timeout: languages
            .iter()
            .map(|l| (l.clone(), args.server_idle(l)))
            .collect(),
        languages: languages.into_iter().collect(),
        token: args.operation,
    };
    save(&dir, &path(&dir, &id), &lease)?;
    if !running {
        launch(args)?
    }
    Ok((id, owner))
}

fn signals() -> Result<Arc<AtomicBool>> {
    let stop = Arc::new(AtomicBool::new(false));
    for sig in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
        signal_hook::flag::register(sig, Arc::clone(&stop))?;
    }
    crate::native::session_handles_signals();
    Ok(stop)
}
pub fn start(
    base: &Path,
    args: &Args,
    roots: &[workspace::Workspace],
    languages: BTreeSet<String>,
    idle: u64,
) -> Result<bool> {
    // SAFETY: getppid has no preconditions.
    let parent = unsafe { libc::getppid() };
    let stop = if args.foreground {
        Some(signals()?)
    } else {
        None
    };
    let (id, owner) = register(base, args, languages, idle)?;
    let dir = Index::session_dir(base)?;
    let state_file = dir.join("session-state");
    let lease = path(&dir, &id);
    let deadline = Instant::now() + Duration::from_secs(args.timeout + 3);
    let mut revision = None;
    let result = (|| -> Result<bool> {
        loop {
            if let Some(flag)=&stop
                // SAFETY: getppid has no preconditions.
                && (flag.load(Ordering::Relaxed)||unsafe{libc::getppid()}!=parent)
            {
                break;
            }
            if !lease.try_exists()? || !locked(&owner)? {
                ensure!(
                    args.foreground && revision.is_some(),
                    "project session stopped"
                );
                break;
            }
            let state = if args.detach {
                State::default()
            } else {
                let state = read::<State>(&state_file).ok().filter(|s| {
                    s.clients
                        .get(&id)
                        .is_some_and(|l| l.token == args.operation)
                });
                let Some(state) = state else {
                    ensure!(Instant::now() < deadline, "project startup timeout");
                    thread::sleep(Duration::from_millis(20));
                    continue;
                };
                state
            };
            if revision.is_none() {
                let ok = report(args, roots, &state)?;
                if !args.foreground || !ok {
                    return Ok(ok);
                }
            } else if revision != Some(state.revision) {
                if state.failed {
                    args.progress("index.failed", "Refresh failed", json!({}));
                } else {
                    args.indexed(true, Some(state.updated), state.partial);
                }
            }
            revision = Some(state.revision);
            thread::sleep(Duration::from_millis(75));
        }
        Ok(true)
    })();
    if args.foreground || result.is_err() {
        let _gate = gate(base)?;
        if read::<Lease>(&lease).is_ok_and(|l| l.token == args.operation) {
            let _ = fs::remove_file(&lease);
        }
        if args.foreground {
            args.progress("watch.stopped", "Watch mode stopped", json!({}));
        }
    }
    result
}

fn incomplete(state: &State) -> bool {
    state.failed || state.partial || !state.errors.is_empty()
}
#[test]
fn failed_index_is_incomplete_even_with_ready_servers() {
    let state = State {
        failed: true,
        ..State::default()
    };
    assert!(incomplete(&state));
}

fn report(args: &Args, roots: &[workspace::Workspace], state: &State) -> Result<bool> {
    let watching = !args.detach && !state.failed;
    if watching {
        args.indexed(false, None, incomplete(state));
    }
    let mut rows = vec![];
    for (root, lang) in roots {
        let idle = state
            .idle_timeout
            .get(lang)
            .copied()
            .unwrap_or_else(|| args.server_idle(lang));
        let mut row = json!({"root":root,"lang":lang,"idle":idle});
        if args.detach {
            row["requested"] = json!(true);
            row["hook_timeout_minutes"] = json!(args.hook_minutes);
            if !args.json {
                println!(
                    "requested {lang} {} hook={}m",
                    root.display(),
                    args.hook_minutes
                );
            }
        } else if args.policy(lang) == analysis::Policy::Native {
            let backend = if state.degraded.contains(lang) {
                "syntax"
            } else {
                "native"
            };
            row["backend"] = json!(backend);
            row["ready"] = json!(!state.failed);
            if !args.json && !args.events {
                println!("{backend} {lang} {}", root.display());
            }
        } else if let Some(e) = state
            .workspace_errors
            .get(lang)
            .and_then(|errors| errors.get(root))
            .or_else(|| state.errors.get(lang))
        {
            args.progress(
                "server.failed",
                &format!("Language server unavailable ({lang})"),
                json!({"language":lang,"error":e}),
            );
            row["effective"] = json!("syntax");
            row["ready"] = json!(!state.failed);
            row["error"] = json!(e);
            if !args.json {
                eprintln!("{lang}: {e}. Using syntax.");
            }
        } else {
            row["ready"] = json!(true);
            if args.events {
                args.progress("server.ready", "", json!({"language":lang,"idle":idle}));
            } else if !args.json {
                println!("ready {lang} {} idle={idle}s", root.display());
            }
        }
        rows.push(row);
    }
    if watching {
        args.watching(crate::session::terminal_session().is_some());
    }
    if args.json {
        if rows.len() == 1 {
            println!("{}", rows[0]);
        } else {
            println!("{}", json!(rows));
        }
    }
    Ok(!state.failed)
}

pub fn control(base: &Path, args: &Args) -> Result<bool> {
    let dir = Index::session_dir(base)?;
    let owner = watch_file(base, "watch-owner")?;
    if args.mode == Mode::Stop {
        let gate = gate(base)?;
        let id = if args.detach { hook_id() } else { local_id() };
        let mut removed = 0;
        for (name, _) in clients(&dir)? {
            if args.all || name == id {
                fs::remove_file(path(&dir, &name))?;
                removed += 1;
            }
        }
        let last = clients(&dir)?.is_empty();
        drop(gate);
        let deadline = Instant::now() + Duration::from_secs(args.timeout);
        while last && locked(&owner)? && clients(&dir)?.is_empty() {
            ensure!(Instant::now() < deadline, "worker still shutting down");
            thread::sleep(Duration::from_millis(30));
        }
        let running = locked(&owner)?;
        if args.json {
            println!("{}", json!({"released":removed,"running":running}));
        } else if !running {
            println!("Stopped · Watch OFF")
        } else if removed > 0 {
            println!("Disconnected · Watch ON")
        } else {
            println!("No matching client · Watch ON (stop --all to stop the project)")
        }
        return Ok(true);
    }
    let running = locked(&owner)?;
    let state = if running {
        read::<State>(&dir.join("session-state")).unwrap_or_default()
    } else {
        State::default()
    };
    let options = settings::options(base, args.config.as_deref()).unwrap_or_default();
    let mut status = args.clone();
    status.policies = state.effective(&options);
    let _native = crate::native::scope(base, &status, &options);
    if args.json {
        let mut result = query::semantic::summary(base, &status)?;
        for (lang, configured) in &options.configured {
            result["analysis"][lang] = json!({"configured":configured,"effective":status.policy(lang),
                "lsp_enabled":options.lsp_enabled.get(lang)==Some(&true),
                "backend":if status.policy(lang)==analysis::Policy::Native{"native"}else if status.policy(lang)==analysis::Policy::Syntax{"syntax"}else{"lsp"},
                "dynamic_fallback":options.dynamic_fallback.get(lang).copied().unwrap_or(false)});
        }
        result["running"] = json!(running);
        result["watch"] = json!(running && state.pid != 0);
        result["pid"] = json!((state.pid != 0).then_some(state.pid));
        result["clients"] = json!(state.clients.values().collect::<Vec<_>>());
        result["servers"] = json!(state.servers);
        result["server_idle_seconds"] = json!(state.idle_timeout.values().max());
        result["idle_timeout"] = json!(state.idle_timeout);
        result["errors"] = json!(state.errors);
        result["workspace_errors"] = json!(state.workspace_errors);
        result["partial"] = json!(state.partial || state.failed);
        println!("{result}");
    } else {
        let active = if !running {
            "Stopped · Watch OFF"
        } else if state.pid == 0 {
            "Starting · Watch pending"
        } else {
            "Running · Watch ON"
        };
        let index = match Index::current(base) {
            Ok(i) if state.partial || state.failed || !i.skipped().is_empty() => "partial",
            Ok(_) => "current",
            Err(_) if Index::generation(base).is_ok() => "stale",
            Err(_) => "missing",
        };
        let server = if !running {
            ""
        } else if state.pid == 0 {
            " · LSP pending"
        } else if !state.errors.is_empty() {
            " · LSP error"
        } else if state.servers.values().any(|s| s == "ready") {
            " · LSP ready"
        } else {
            " · LSP idle"
        };
        println!("{active} · Index {index}{server}");
        for (lang, configured) in &options.configured {
            let effective = status.policy(lang);
            println!(
                "{lang} · configured {} · effective {} · LSP {}",
                json!(configured).as_str().unwrap_or_default(),
                json!(effective).as_str().unwrap_or_default(),
                if options.lsp_enabled.get(lang) == Some(&true) {
                    "enabled"
                } else {
                    "disabled"
                }
            );
        }
    }
    Ok(true)
}

#[cfg(test)]
mod fallback_tests {
    use super::*;

    #[test]
    fn unlocked_state_and_failed_monitor_do_not_suppress_fallback() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        fs::DirBuilder::new()
            .mode(0o700)
            .create(root.join(".codegraph"))
            .unwrap();
        let mut options = settings::Options::default();
        for lang in ["rust", "python"] {
            options
                .policies
                .insert(lang.into(), analysis::Policy::Indexed);
            options.dynamic_fallback.insert(lang.into(), true);
        }
        let modes = || query_policies(&root, &options).unwrap();
        assert_eq!(modes()["rust"], analysis::Policy::Dynamic);
        assert!(!root.join(".codegraph/cache").exists());
        let owner = watch_file(&root, "watch-owner").unwrap();
        owner.lock().unwrap();
        let cache = Index::session_dir(&root).unwrap();
        let lease = Lease {
            kind: "terminal".into(),
            pid: None,
            languages: vec!["rust".into(), "python".into()],
            idle_timeout: Default::default(),
            seconds: None,
            token: 1,
        };
        let state = State {
            pid: std::process::id(),
            clients: BTreeMap::from([("fixture".into(), lease)]),
            servers: BTreeMap::from([
                ("rust".into(), "idle".into()),
                ("python".into(), "ready".into()),
            ]),
            partial: true,
            degraded: vec!["python".into()],
            ..Default::default()
        };
        save(&cache, &cache.join("session-state"), &state).unwrap();
        assert_eq!(modes()["rust"], analysis::Policy::Indexed);
        assert_eq!(modes()["python"], analysis::Policy::Dynamic);
        drop(owner);
        assert_eq!(modes()["rust"], analysis::Policy::Dynamic);
    }
}
