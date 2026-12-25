//! Local requests use atomic file publication. No network or socket permission is needed.
//! Only the launching CLI supplies the server command, through the worker's inherited stdin.
use super::*;
use std::{
    fs::{File, TryLockError},
    hash::{Hash, Hasher},
    io::{BufRead, BufReader, Write},
    os::unix::{
        fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
        process::CommandExt,
    },
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

#[derive(serde::Serialize, Deserialize, Hash)]
struct Setup {
    root: PathBuf,
    lang: String,
    cmd: Vec<String>,
    idle: u64,
    terminal: Option<libc::pid_t>,
}

fn poll_delay(elapsed: Duration) -> Duration {
    Duration::from_millis(if elapsed < Duration::from_millis(150) {
        3
    } else {
        20
    })
}
#[derive(serde::Serialize, Deserialize)]
struct Batch {
    report: query::Report,
    reused: bool,
    startup_ms: f64,
    query_ms: f64,
}
impl Batch {
    fn run(project: &mut Project, args: &Args, started: Option<Instant>) -> Self {
        let startup_ms = started.map_or(0.0, |s| s.elapsed().as_secs_f64() * 1000.0);
        let start = Instant::now();
        let report = project.batch(args);
        Self {
            report,
            reused: started.is_none(),
            startup_ms,
            query_ms: start.elapsed().as_secs_f64() * 1000.0,
        }
    }
    fn finish(self, args: &Args, lang: &str) -> query::Report {
        if args.timings {
            eprintln!(
                "codegraph lang={lang} server={} startup_ms={:.3} query_ms={:.3}",
                if self.reused { "reused" } else { "started" },
                self.startup_ms,
                self.query_ms
            );
        }
        self.report
    }
}
type Reply = std::result::Result<Batch, String>;

fn address(setup: &Setup) -> Result<PathBuf> {
    let mut hash = xxhash_rust::xxh3::Xxh3::new();
    let exe = std::env::current_exe()?;
    (exe.metadata()?.modified()?, exe).hash(&mut hash);
    if crate::profiles::policy(&setup.lang).shared_owner {
        // A Rust workspace has one queue regardless of client, terminal or idle policy.
        (&setup.root, &setup.lang, &setup.cmd).hash(&mut hash);
    } else {
        setup.hash(&mut hash);
    }
    for key in crate::profiles::policy(&setup.lang).session_env {
        std::env::var_os(key).hash(&mut hash);
    }
    let program = setup.cmd.first().context("empty server command")?;
    workspace::hash_search_path(&mut hash, program);
    // Explicit sharing is scoped to a trusted project and the same sandbox environment.
    if setup.idle != 0 && !crate::profiles::policy(&setup.lang).shared_owner {
        let named = std::env::var_os("CODEGRAPH_SESSION").filter(|v| !v.is_empty());
        named.is_some().hash(&mut hash);
        named
            .or_else(|| std::env::var_os("CODEX_THREAD_ID"))
            .hash(&mut hash);
    }
    workspace::hash_environment(&mut hash);
    // A saved graph carries no execution privileges. A live server inherits its launcher's.
    std::env::var_os("CODEX_SANDBOX_NETWORK_DISABLED").hash(&mut hash);
    Ok(std::env::temp_dir().join(format!(".codegraph-{:016x}", hash.finish())))
}
fn endpoint(setup: &Setup) -> Result<PathBuf> {
    let dir = address(setup)?;
    match fs::DirBuilder::new().mode(0o700).create(&dir) {
        Err(e) if e.kind() != std::io::ErrorKind::AlreadyExists => return Err(e.into()),
        _ => {}
    }
    let meta = dir.symlink_metadata()?;
    // SAFETY: geteuid has no preconditions.
    ensure!(
        meta.is_dir() && meta.uid() == unsafe { libc::geteuid() } && meta.mode() & 0o077 == 0,
        "unsafe session directory"
    );
    Ok(dir)
}

pub use codegraph_lsp::locked;
// Lock the private directory itself so a clean exit leaves no lock file.
pub(crate) struct SessionDir(PathBuf);
impl Drop for SessionDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir(&self.0);
    }
}
fn discard_job(job: &Path) {
    for file in [
        "pending",
        "request",
        "claimed",
        "client.lock",
        "output",
        "reply",
    ] {
        let _ = fs::remove_file(job.join(file));
    }
    let _ = fs::remove_dir(job);
}
fn start(setup: &Setup, initial: Option<&Args>) -> Result<()> {
    let mut command = Command::new(std::env::current_exe()?);
    if initial.is_some() || crate::profiles::policy(&setup.lang).shared_owner {
        // SAFETY: setsid is async-signal-safe. This child is not a process group leader.
        unsafe {
            command.pre_exec(|| {
                if libc::setsid() < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
    } else {
        command.process_group(0);
    }
    let mut child = command
        .arg("--session-worker")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    serde_json::to_writer(
        child.stdin.take().context("worker stdin")?,
        &(setup, initial),
    )?;
    let mut line = String::new();
    BufReader::new(child.stdout.take().context("worker stdout")?).read_line(&mut line)?;
    ensure!(
        line.trim() == "ready",
        "worker startup: {}",
        if line.is_empty() {
            "unexpected EOF"
        } else {
            line.trim()
        }
    );
    Ok(())
}
fn submit(setup: &Setup, args: &Args) -> Result<(Reply, File)> {
    exchange(setup, args, Duration::from_secs(args.timeout + 1))
}
fn exchange(
    setup: &Setup,
    payload: &impl serde::Serialize,
    timeout: Duration,
) -> Result<(Reply, File)> {
    let dir = endpoint(setup)?;
    let job = tempfile::Builder::new().prefix("job-").tempdir_in(&dir)?;
    let worker = File::open(&dir)?;
    let client = File::create_new(job.path().join("client.lock"))?;
    client.lock()?;
    fs::write(job.path().join("pending"), serde_json::to_vec(payload)?)?;
    let request = job.path().join("request");
    let reply = job.path().join("reply");
    fs::rename(job.path().join("pending"), &request)?;
    let submitted = Instant::now();
    let deadline = submitted + timeout;
    let mut started = false;
    loop {
        if reply.try_exists()? {
            return Ok((serde_json::from_slice(&fs::read(reply)?)?, client));
        }
        if !locked(&worker)? {
            if reply.try_exists()? {
                continue;
            }
            ensure!(
                setup.idle != 0 && !started && request.try_exists()?,
                "worker exited during request"
            );
            start(setup, None)?;
            started = true;
        }
        if Instant::now() >= deadline {
            return Ok((Err("session timeout".into()), client));
        }
        thread::sleep(poll_delay(submitted.elapsed()));
    }
}
// The controlling terminal survives redirected stdio. Its session leader
// distinguishes terminal tabs without tying an agent to a short-lived shell.
pub(crate) fn terminal_session() -> Option<libc::pid_t> {
    let _tty = File::open("/dev/tty").ok()?;
    // SAFETY: zero requests the calling process's session ID.
    let id = unsafe { libc::getsid(0) };
    (id > 0).then_some(id)
}

fn terminal_closed(leader: libc::pid_t) -> bool {
    // SAFETY: signal zero only tests whether the session leader still exists.
    if unsafe { libc::kill(leader, 0) } < 0
        && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
    {
        return true;
    }
    File::open("/dev/tty").is_err_and(|e| matches!(e.raw_os_error(), Some(libc::ENXIO | libc::EIO)))
}

fn setup(root: &Path, lang: &str, cmd: &[String], idle: u64) -> Setup {
    Setup {
        root: root.into(),
        lang: lang.into(),
        cmd: cmd.to_vec(),
        idle,
        terminal: (!crate::profiles::policy(lang).shared_owner)
            .then(terminal_session)
            .flatten(),
    }
}

fn running(setup: &Setup) -> bool {
    address(setup).is_ok_and(|path| path.is_dir())
        && endpoint(setup)
            .and_then(|dir| locked(&File::open(dir)?))
            .unwrap_or(false)
}
fn available(mut local: Setup) -> Option<Setup> {
    if running(&local) {
        return Some(local);
    }
    local.terminal.take()?;
    running(&local).then_some(local)
}
pub fn running_for(root: &Path, lang: &str, cmd: &[String], idle: u64) -> bool {
    available(setup(root, lang, cmd, idle)).is_some()
}
// Keep the client lock alive until the entire foreground start has completed.
pub fn prewarm(
    root: &Path,
    lang: &str,
    cmd: &[String],
    args: &Args,
    idle: u64,
) -> Result<Option<File>> {
    let mut target = setup(root, lang, cmd, idle);
    if args.detach {
        target.terminal = None;
        start(&target, Some(args))?;
        return Ok(None);
    }
    let (reply, lease) = submit(&target, args)?;
    let batch = reply.map_err(anyhow::Error::msg)?;
    batch.finish(args, lang);
    Ok(Some(lease))
}
// A standalone index or one-shot query either owns the server queue for its
// lifetime or runs inside the existing owner. Never race it with a fallback.
pub(crate) enum ServerAccess {
    Exclusive(File, SessionDir),
    Served(query::Report),
}
pub(crate) fn server_owner(
    root: &Path,
    lang: &str,
    cmd: &[String],
    args: &Args,
) -> Result<ServerAccess> {
    // If a transient owner exits between the probe and submission, let
    // submit elect a replacement to service the still-pending job.
    let target = setup(root, lang, cmd, 1);
    let dir = endpoint(&target)?;
    let owner = File::open(&dir)?;
    match owner.try_lock() {
        Ok(()) => Ok(ServerAccess::Exclusive(owner, SessionDir(dir))),
        Err(TryLockError::WouldBlock) => {
            let (reply, _) = submit(&target, args)?;
            Ok(ServerAccess::Served(
                reply.map_err(anyhow::Error::msg)?.finish(args, lang),
            ))
        }
        Err(TryLockError::Error(e)) => Err(e.into()),
    }
}
pub fn once(root: &Path, lang: &str, cmd: &[String], args: &Args) -> Result<query::Report> {
    let _exclusive = if crate::profiles::policy(lang).shared_owner {
        match server_owner(root, lang, cmd, args)? {
            ServerAccess::Exclusive(owner, dir) => Some((owner, dir)),
            ServerAccess::Served(report) => return Ok(report),
        }
    } else {
        None
    };
    let start = Instant::now();
    let mut project = Project::start(root, lang, cmd, args, None)?;
    Ok(Batch::run(&mut project, args, Some(start)).finish(args, lang))
}
pub fn request(
    root: &Path,
    lang: &str,
    cmd: &[String],
    args: &Args,
    idle: u64,
) -> Result<query::Report> {
    let setup =
        available(setup(root, lang, cmd, idle)).unwrap_or_else(|| setup(root, lang, cmd, idle));
    match submit(&setup, args) {
        Ok((response, _)) => Ok(response.map_err(anyhow::Error::msg)?.finish(args, lang)),
        Err(e) if crate::profiles::policy(lang).shared_owner => Err(e),
        Err(e) => {
            logging::error("session_fallback", &e);
            eprintln!("session unavailable ({e:#}); using one-shot server");
            once(root, lang, cmd, args)
        }
    }
}

fn execute(
    setup: &Setup,
    cached: &mut Option<(workspace::Stamp, Project)>,
    client: &File,
    args: &Args,
) -> Result<Batch> {
    ensure!((1..=600).contains(&args.timeout), "invalid timeout");
    let mut stamp = workspace::stamp(
        &setup.root,
        &workspace::explicit_files(args.root.as_deref().unwrap_or(&setup.root), &args.targets),
        &setup.lang,
    )?;
    let mut start = None;
    if args.idle == Some(0) {
        cached.take();
    }
    let reuse = if let Some((old, project)) = cached {
        project.server.client = Some(client.try_clone()?);
        project.server.reset_deadline(args.timeout);
        if !project.server.reusable
            || project.command_id != workspace::command_id(&setup.root, &setup.cmd)
        {
            false
        } else if *old == stamp {
            true
        } else {
            project.retained = None;
            project.synchronize(old, &stamp).is_ok()
        }
    } else {
        false
    };
    if !reuse {
        drop(cached.take());
        start = Some(Instant::now());
        let project = Project::start(
            &setup.root,
            &setup.lang,
            &setup.cmd,
            args,
            Some(client.try_clone()?),
        )?;
        stamp.record_initial_lock(&setup.root, &setup.lang)?;
        *cached = Some((stamp, project));
    } else if let Some((old, _)) = cached {
        *old = stamp;
    }
    let (stamp, project) = cached.as_mut().context("no server")?;
    let result = if args.mode == Mode::Index {
        let startup_ms = start.map_or(0., |s| s.elapsed().as_secs_f64() * 1000.);
        let before = Instant::now();
        query::semantic::try_warm(project, stamp, args).map(|()| Batch {
            report: Default::default(),
            reused: reuse,
            startup_ms,
            query_ms: before.elapsed().as_secs_f64() * 1000.,
        })
    } else {
        Ok(Batch::run(project, args, start))
    };
    project.server.client = None;
    if args.idle == Some(0) {
        cached.take();
    }
    result
}

fn next_job(dir: &Path) -> Result<Option<PathBuf>> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        if !entry.file_name().to_string_lossy().starts_with("job-")
            || !entry.file_type().is_ok_and(|t| t.is_dir())
        {
            continue;
        }
        let path = entry.path();
        if path.join("request").try_exists()? {
            return Ok(Some(path));
        }
        // The client takes the lock before writing pending. An empty directory
        // or a lone lock file can still belong to a client setting up its job.
        if ["pending", "claimed", "output", "reply"]
            .iter()
            .any(|name| path.join(name).is_file())
            && let Ok(client) = File::open(path.join("client.lock"))
            && client.try_lock().is_ok()
        {
            discard_job(&path);
        }
    }
    Ok(None)
}

// Keep project coordination locks in the private index directory.
pub fn watch_file(base: &Path, name: &str) -> Result<File> {
    Ok(File::options()
        .create(true)
        .truncate(false)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .read(true)
        .write(true)
        .open(Index::session_dir(base)?.join(name))?)
}
mod enrich;
pub(crate) mod shared;
// Poll only the cheap publication identity. The shared watcher already handles
// event coalescing, ignored files and atomic publication of the syntax layer.
struct Monitor {
    inputs: Option<query::semantic::Inputs>,
    args: Args,
    generation: Option<codegraph::Generation>,
    dependency_key: Option<u64>,
    #[cfg(feature = "python-lsp")]
    modules: Vec<PathBuf>,
    next: Instant,
}
impl Monitor {
    fn new(args: &Args, setup: &Setup) -> Option<Self> {
        if args.no_index || !crate::analysis::LANGUAGES.contains(&setup.lang.as_str()) {
            return None;
        }
        let base = args.root.as_deref()?;
        Some(Self {
            args: args.clone(),
            inputs: None,
            generation: Index::generation(base).ok(),
            #[cfg(feature = "python-lsp")]
            modules: Vec::new(),
            dependency_key: None,
            next: Instant::now(),
        })
    }
    fn update(
        &mut self,
        setup: &Setup,
        cached: &mut Option<(workspace::Stamp, Project)>,
        refresh: &query::semantic::Refresh,
    ) -> Result<bool> {
        if Instant::now() < self.next {
            return Ok(false);
        }
        self.next = Instant::now()
            + Duration::from_millis(crate::profiles::policy(&setup.lang).poll_ms.unwrap_or(200));
        let base = self.args.root.as_deref().context("missing index root")?;
        let current = Index::generation(base)?;
        let dependency_key = match crate::profiles::policy(&setup.lang).dependency_key {
            #[cfg(feature = "python-lsp")]
            Some(key) => {
                if self.dependency_key.is_none() || self.generation != Some(current) {
                    self.modules = workspace::python_modules(refresh.index(base)?.graph()?);
                }
                Some(key(&setup.root, &self.modules))
            }
            _ => Some(workspace::dependency_stamp(&setup.root, &setup.lang)),
        };
        // The first observation establishes a baseline for the already warm server.
        if self.dependency_key.is_none() && self.generation == Some(current) {
            self.dependency_key = dependency_key;
        }
        if self.dependency_key.is_some() && self.dependency_key != dependency_key {
            cached.take();
        }
        if self.generation == Some(current) && self.dependency_key == dependency_key {
            return Ok(false);
        }
        // The project generation also advances for edits in unrelated languages.
        if self.generation.is_some()
            && self.dependency_key == dependency_key
            && self.args.saved(&setup.lang)
            && let Some(previous) = self.inputs
            && refresh.index(base)?.publication() == current
            && previous
                == query::semantic::inputs(
                    base,
                    &setup.root,
                    &setup.lang,
                    &self.args,
                    refresh.index(base)?,
                )?
            && query::semantic::path(base, &setup.root, &setup.lang)?.is_file()
        {
            self.generation = Some(current);
            return Ok(false);
        }
        logging::new_operation();
        let stamp = workspace::stamp(&setup.root, &[], &setup.lang)?;
        let identity =
            Config::load(base, self.args.config.as_deref())?.identity(&setup.lang, &setup.root);
        ensure!(
            identity.is_some() && identity == workspace::command_id(&setup.root, &setup.cmd),
            "server configuration changed, restart the session"
        );
        #[cfg(feature = "swift-lsp")]
        if crate::profiles::policy(&setup.lang).rebase
            && query::semantic::refresh_swift(base, &setup.root, &self.args)?
        {
            self.inputs = None;
            // Keep the old document stamp. A live job must synchronize
            // against that stamp or restart before using the server.
            self.generation = Some(current);
            self.dependency_key = dependency_key;
            return Ok(true);
        }
        if let Some((old, p)) = cached {
            p.server.reset_deadline(self.args.timeout);
            if !p.server.reusable
                || p.command_id != identity
                || (*old != stamp && p.synchronize(old, &stamp).is_err())
            {
                cached.take();
            }
        }
        if cached.is_none() {
            let cmd = Config::load(base, self.args.config.as_deref())?
                .command(&setup.lang, &setup.root)?;
            ensure!(
                cmd == setup.cmd,
                "server configuration changed, restart the session"
            );
            let p = Project::start(&setup.root, &setup.lang, &cmd, &self.args, None)?;
            *cached = Some((stamp, p));
        } else if let Some((old, _)) = cached {
            *old = stamp;
        }
        if let Some((stamp, p)) = cached {
            self.inputs = refresh.warm(p, stamp, &self.args)?;
            if self.inputs.is_some() {
                ensure!(
                    refresh.index(base)?.publication() == current,
                    "snapshot changed during refresh"
                );
            }
        }
        self.generation = Some(current);
        self.dependency_key = dependency_key;
        Ok(true)
    }
}
pub fn serve() -> Result<()> {
    // A concurrently spawned sibling can inherit a writer. The end of the
    // setup tuple is the frame boundary, so startup must not wait for EOF.
    let (setup, initial): (Setup, Option<Args>) = Deserialize::deserialize(
        &mut serde_json::Deserializer::from_reader(std::io::stdin().lock()),
    )?;
    ensure!(setup.idle > 0, "invalid idle period");
    let dir = endpoint(&setup)?;
    let owner = File::open(&dir)?;
    // Concurrent launchers can race. Only the lock holder starts a language server.
    let other = match owner.try_lock() {
        Ok(()) => false,
        Err(TryLockError::WouldBlock) => true,
        Err(TryLockError::Error(e)) => return Err(e.into()),
    };
    println!("ready");
    std::io::stdout().flush()?;
    if other {
        return Ok(());
    }
    let _cleanup = SessionDir(dir.clone());
    let mut idle = Duration::from_secs(setup.idle);

    let mut cached: Option<(workspace::Stamp, Project)> = None;
    if let Some(args) = initial {
        logging::configure(
            args.root.as_deref().unwrap_or(&setup.root),
            args.config.as_deref(),
            args.operation,
        );
        let stamp = workspace::stamp(&setup.root, &[], &setup.lang)?;
        let mut project = Project::start(&setup.root, &setup.lang, &setup.cmd, &args, None)?;
        query::semantic::warm(&mut project, &stamp, &args);
        cached = Some((stamp, project));
    }
    let mut since = Instant::now();
    let mut warming: Vec<File> = Vec::new();
    while !setup.terminal.is_some_and(terminal_closed) && dir.is_dir() {
        // Fast servers must not expire while sibling servers are still starting.
        warming.retain(|file| locked(file).unwrap_or(false));
        if !warming.is_empty() {
            since = Instant::now();
        } else if since.elapsed() >= idle {
            break;
        }
        if cached.as_ref().is_some_and(|(_, p)| p.server.cancelled()) {
            break;
        }
        let Some(job) = next_job(&dir)? else {
            // Yield to a watcher only between requests, after dropping the live server.
            if crate::profiles::policy(&setup.lang).shared_owner
                && let Ok(request) = File::open(dir.join("watch-request"))
                && locked(&request)?
            {
                break;
            }
            thread::sleep(if warming.is_empty() {
                poll_delay(since.elapsed())
            } else {
                Duration::from_millis(20)
            });
            continue;
        };
        if let Some((client, args)) = handle_job(&setup, &mut cached, &job)? {
            if let Some(seconds) = args.idle.filter(|n| *n > 0) {
                idle = Duration::from_secs(seconds);
            }
            if args.mode == Mode::Start {
                warming.push(client);
            }
            since = Instant::now();
        }
    }
    Ok(())
}
fn handle_job(
    setup: &Setup,
    cached: &mut Option<(workspace::Stamp, Project)>,
    job: &Path,
) -> Result<Option<(File, Args)>> {
    let claim = (|| -> Result<(File, Args)> {
        let client = File::open(job.join("client.lock"))?;
        let request = job.join("request");
        let args = serde_json::from_slice(&fs::read(&request)?)?;
        fs::rename(request, job.join("claimed"))?;
        Ok((client, args))
    })();
    let (client, args) = match claim {
        Ok(v) => v,
        Err(e) => {
            logging::error("session_claim", &e);
            discard_job(job);
            return Ok(None);
        }
    };
    if !locked(&client)? {
        discard_job(job);
        return Ok(None);
    }
    logging::configure(
        args.root.as_deref().unwrap_or(&setup.root),
        args.config.as_deref(),
        args.operation,
    );
    let response = execute(setup, cached, &client, &args)
        .inspect_err(|e| logging::error("worker_request", e))
        .map_err(|e| format!("{e:#}"));
    if cached.as_ref().is_some_and(|(_, p)| !p.server.reusable) {
        cached.take();
    }
    if !locked(&client)? {
        discard_job(job);
        return Ok(None);
    }
    let pending = job.join("output");
    let bytes = serde_json::to_vec(&response)?;
    if let Err(e) = fs::write(&pending, bytes).and_then(|_| fs::rename(pending, job.join("reply")))
    {
        if e.kind() != std::io::ErrorKind::NotFound {
            return Err(e.into());
        }
        discard_job(job);
        return Ok(None);
    }
    Ok(response.ok().map(|_| (client, args)))
}

#[test]
fn abandoned_replies_are_removed_only_after_client_unlocks() {
    let d = tempfile::tempdir().unwrap();
    let job = d.path().join("job-sample");
    fs::create_dir(&job).unwrap();
    let lock = File::create_new(job.join("client.lock")).unwrap();
    lock.lock().unwrap();
    fs::write(job.join("reply"), "data").unwrap();
    assert!(next_job(d.path()).unwrap().is_none());
    assert!(job.join("reply").exists());
    drop(lock);
    assert!(next_job(d.path()).unwrap().is_none());
    assert!(!job.exists());
}

#[test]
fn failed_refresh_does_not_consume_the_publication() {
    use clap::Parser;
    let d = tempfile::tempdir().unwrap();
    let root = d.path().canonicalize().unwrap();
    fs::write(root.join("lib.rs"), "fn first(){}").unwrap();
    let config = root.join("test.toml");
    fs::write(&config, "rust = [").unwrap();
    Index::refresh(&root).unwrap();
    let mut args = Args::parse_from(["cg", "start"]);
    args.root = Some(root.clone());
    args.config = Some(config);
    let setup = Setup {
        root: root.clone(),
        lang: "rust".into(),
        cmd: vec!["unused".into()],
        idle: 1,
        terminal: None,
    };
    let mut m = Monitor::new(&args, &setup).unwrap();
    fs::write(root.join("lib.rs"), "fn second(){}").unwrap();
    Index::refresh(&root).unwrap();
    for _ in 0..2 {
        m.next = Instant::now();
        assert!(
            m.update(&setup, &mut None, &Default::default()).is_err(),
            "failed publication must remain retryable"
        );
    }
}
