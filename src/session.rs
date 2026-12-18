//! Local requests use atomic file publication. No network or socket permission is needed.
//! Only the launching CLI supplies the server command, through the worker's inherited stdin.
use super::*;
use std::{
    fs::{File, TryLockError},
    hash::{Hash, Hasher},
    io::{BufRead, BufReader, Write},
    os::unix::{
        fs::{DirBuilderExt, MetadataExt},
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
pub const DEFAULT_IDLE: u64 = 30;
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
    #[serde(default)]
    partial: bool,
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
            partial: false,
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
    (exe.metadata()?.modified()?, exe, setup).hash(&mut hash);
    let program = setup.cmd.first().context("empty server command")?;
    workspace::hash_search_path(&mut hash, program);
    // Explicit sharing is scoped to a trusted project and the same sandbox environment.
    let named = std::env::var_os("CODEGRAPH_SESSION").filter(|v| !v.is_empty());
    named.is_some().hash(&mut hash);
    named
        .or_else(|| std::env::var_os("CODEX_THREAD_ID"))
        .hash(&mut hash);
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

// Probe a separately opened descriptor. The OS releases the lock even after a forced exit.
pub fn locked(file: &File) -> Result<bool> {
    match file.try_lock() {
        Err(TryLockError::WouldBlock) => Ok(true),
        Err(TryLockError::Error(e)) => Err(e.into()),
        Ok(()) => {
            file.unlock()?;
            Ok(false)
        }
    }
}
// Lock the private directory itself so a clean exit leaves no lock file.
struct SessionDir(PathBuf);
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
    if initial.is_some() {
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
    let dir = endpoint(setup)?;
    let job = tempfile::Builder::new().prefix("job-").tempdir_in(&dir)?;
    let worker = File::open(&dir)?;
    let client = File::create_new(job.path().join("client.lock"))?;
    client.lock()?;
    fs::write(job.path().join("pending"), serde_json::to_vec(args)?)?;
    let request = job.path().join("request");
    let reply = job.path().join("reply");
    fs::rename(job.path().join("pending"), &request)?;
    let submitted = Instant::now();
    let deadline = submitted + Duration::from_secs(args.timeout + 1);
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
                !started && request.try_exists()?,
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
        terminal: terminal_session(),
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
pub fn active_idle(root: &Path, lang: &str, cmd: &[String]) -> u64 {
    available(setup(root, lang, cmd, DEFAULT_IDLE)).map_or(0, |s| s.idle)
}
// Keep the client lock alive until the entire foreground start has completed.
pub fn prewarm(
    root: &Path,
    lang: &str,
    cmd: &[String],
    args: &Args,
    idle: u64,
) -> Result<(Option<File>, bool)> {
    let mut target = setup(root, lang, cmd, idle);
    if args.detach {
        target.terminal = None;
        start(&target, Some(args))?;
        return Ok((None, false));
    }
    let (reply, lease) = submit(&target, args)?;
    let batch = reply.map_err(anyhow::Error::msg)?;
    let partial = batch.partial;
    batch.finish(args, lang);
    Ok((Some(lease), partial))
}
pub fn once(root: &Path, lang: &str, cmd: &[String], args: &Args) -> Result<query::Report> {
    let start = Instant::now();
    let mut project = Project::start(root, lang, cmd, args.timeout, None)?;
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
    let stamp = workspace::stamp(
        &setup.root,
        &workspace::explicit_files(args.root.as_deref().unwrap_or(&setup.root), &args.targets),
        &setup.lang,
    )?;
    let mut start = None;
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
        *cached = Some((
            stamp,
            Project::start(
                &setup.root,
                &setup.lang,
                &setup.cmd,
                args.timeout,
                Some(client.try_clone()?),
            )?,
        ));
    } else if let Some((old, _)) = cached {
        *old = stamp;
    }
    let project = &mut cached.as_mut().context("no server")?.1;
    let result = Batch::run(project, args, start);
    project.server.client = None;
    Ok(result)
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

// Shared locks survive individual language exits and are released by the OS
// even when a worker is killed. Serialize startup through the readiness message.
pub fn watch_file(base: &Path, name: &str) -> Result<File> {
    Ok(File::options()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(Index::cache_dir(base)?.join(name))?)
}
struct Watch {
    base: PathBuf,
    _lease: File,
    owner: File,
}
impl Watch {
    fn start(base: &Path, wait: bool) -> Result<Self> {
        let gate = watch_file(base, "watch-start")?;
        gate.lock()?;
        let lease = watch_file(base, "watch-clients")?;
        lease.lock_shared()?;
        let owner = watch_file(base, "watch-owner")?;
        if !locked(&owner)? {
            let mut child = Command::new(std::env::current_exe()?)
                .args(["index", "--watch", "--follow-session", "--root"])
                .arg(base)
                .process_group(0)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()?;
            let mut output = BufReader::new(child.stdout.take().context("watcher stdout")?);
            let ready = move || -> Result<()> {
                let mut line = String::new();
                let result = output.read_line(&mut line);
                drop(gate);
                thread::spawn(move || {
                    let _ = child.wait();
                });
                ensure!(result? > 0, "watcher failed before initialization");
                Ok(())
            };
            if wait {
                ready()?;
            } else {
                thread::spawn(ready);
            }
        } else if wait {
            Index::require(base)?;
        }
        Ok(Self {
            base: base.into(),
            _lease: lease,
            owner,
        })
    }
}

mod enrich;
// Poll only the cheap publication identity. The shared watcher already handles
// event coalescing, ignored files and atomic publication of the syntax layer.
struct Monitor {
    args: Args,
    generation: Option<codegraph::Generation>,
    dependency_key: Option<u64>,
    modules: Vec<PathBuf>,
    next: Instant,
}
impl Monitor {
    fn new(args: &Args, setup: &Setup) -> Option<Self> {
        if args.no_index || !matches!(setup.lang.as_str(), "rust" | "typescript" | "python") {
            return None;
        }
        let base = args.root.as_deref()?;
        Some(Self {
            args: args.clone(),
            generation: Index::generation(base).ok(),
            modules: Vec::new(),
            dependency_key: None,
            next: Instant::now(),
        })
    }
    fn update(
        &mut self,
        setup: &Setup,
        cached: &mut Option<(workspace::Stamp, Project)>,
    ) -> Result<bool> {
        if Instant::now() < self.next {
            return Ok(false);
        }
        self.next =
            Instant::now() + Duration::from_millis(if setup.lang == "python" { 750 } else { 200 });
        let base = self.args.root.as_deref().context("missing index root")?;
        let current = Index::generation(base)?;
        let dependency_key = if setup.lang == "python" {
            if self.dependency_key.is_none() || self.generation != Some(current) {
                self.modules = workspace::python_modules(Index::current(base)?.graph()?);
            }
            Some(workspace::python_dependencies(&setup.root, &self.modules))
        } else {
            Some(workspace::dependency_stamp(&setup.root, &setup.lang))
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
        logging::new_operation();
        let stamp = workspace::stamp(&setup.root, &[], &setup.lang)?;
        let identity =
            Config::load(base, self.args.config.as_deref())?.identity(&setup.lang, &setup.root);
        ensure!(
            identity.is_some() && identity == workspace::command_id(&setup.root, &setup.cmd),
            "server configuration changed, restart the session"
        );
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
            let p = Project::start(&setup.root, &setup.lang, &cmd, self.args.timeout, None)?;
            *cached = Some((stamp, p));
        } else if let Some((old, _)) = cached {
            *old = stamp;
        }
        if let Some((stamp, p)) = cached {
            query::semantic::try_warm(p, stamp, &self.args)?;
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
    ensure!((1..=300).contains(&setup.idle), "invalid idle period");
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
    let idle = Duration::from_secs(setup.idle);

    let mut cached: Option<(workspace::Stamp, Project)> = None;
    let mut watch: Option<Watch> = None;
    let mut plan = initial
        .as_ref()
        .filter(|a| a.enrich)
        .cloned()
        .map(enrich::Plan::new);
    let mut monitor = initial.as_ref().and_then(|a| Monitor::new(a, &setup));
    if let Some(args) = initial {
        logging::configure(
            args.root.as_deref().unwrap_or(&setup.root),
            args.config.as_deref(),
            args.operation,
        );
        if !args.no_index
            && let Some(base) = args.root.as_deref()
        {
            watch = Watch::start(base, false).ok();
        }
        let stamp = workspace::stamp(&setup.root, &[], &setup.lang)?;
        let mut project = Project::start(&setup.root, &setup.lang, &setup.cmd, args.timeout, None)?;
        query::semantic::warm(&mut project, &stamp, &args);
        cached = Some((stamp, project));
    }
    let mut since = Instant::now();
    let mut terminal_watch = false;
    let mut expiry_failures = 0;
    let mut retry_at = Instant::now();
    let mut warming: Vec<File> = Vec::new();
    while !setup.terminal.is_some_and(terminal_closed) {
        // Fast servers must not expire while sibling servers are still starting.
        warming.retain(|file| locked(file).unwrap_or(false));
        if !warming.is_empty() {
            since = Instant::now();
        } else if terminal_watch || since.elapsed() < idle {
            expiry_failures = 0;
        } else if Instant::now() >= retry_at {
            // A native event or the polling fallback can arrive after a short idle
            // lease. Check the publication once before releasing the last watcher.
            if let Some(m) = &mut monitor
                && let Some(base) = m.args.root.clone()
            {
                let refreshed = (|| {
                    if Index::current(&base).is_err() {
                        Index::refresh_with_output(&base, false)?;
                    }
                    m.next = Instant::now();
                    m.update(&setup, &mut cached)
                })();
                match refreshed {
                    Ok(true) => {
                        since = Instant::now();
                        continue;
                    }
                    Ok(false) => {}
                    Err(e) => {
                        logging::error("semantic_refresh", &e);
                        if expiry_failures >= 2 {
                            return Err(e);
                        }
                        expiry_failures += 1;
                        // Keep polling for jobs during a short grace period, even on long leases.
                        retry_at = Instant::now() + Duration::from_millis(200 * expiry_failures);
                        m.next = retry_at;
                        continue;
                    }
                }
            }
            break;
        }
        if cached.as_ref().is_some_and(|(_, p)| p.server.cancelled()) {
            break;
        }
        let Some(job) = next_job(&dir)? else {
            if warming.is_empty()
                && let Some(m) = &mut monitor
            {
                match m.update(&setup, &mut cached) {
                    Ok(true) => since = Instant::now(),
                    Err(e) => {
                        logging::error("semantic_refresh", &e);
                        m.next = Instant::now() + Duration::from_secs(1);
                        if cached.as_ref().is_some_and(|(_, p)| !p.server.reusable) {
                            cached.take();
                        }
                    }
                    _ => {}
                }
                // Release heavy language processes earlier than long-lived watchers.
                let release_after = if terminal_watch {
                    idle.min(Duration::from_secs(15))
                } else {
                    Duration::from_secs(15)
                };
                if (plan.is_none() || terminal_watch && since.elapsed() >= idle)
                    && since.elapsed() >= release_after
                {
                    plan = None;
                    cached.take();
                }
            }
            if warming.is_empty()
                && since.elapsed() >= Duration::from_millis(150)
                && let Some(work) = &mut plan
                && let Some((stamp, project)) = &mut cached
                && !work.step(&setup, stamp, project)
            {
                plan = None;
            }
            if cached.as_ref().is_some_and(|(_, p)| !p.server.reusable) {
                plan = None;
                cached.take();
            }
            thread::sleep(if warming.is_empty() {
                poll_delay(since.elapsed())
            } else {
                Duration::from_millis(20)
            });
            continue;
        };
        let claim = (|| -> Result<(File, Args)> {
            let client = File::open(job.join("client.lock"))?;
            let request = job.join("request");
            let args = serde_json::from_slice(&fs::read(&request)?)?;
            fs::rename(request, job.join("claimed"))?;
            Ok((client, args))
        })();
        let (client, args) = match claim {
            Ok(pair) => pair,
            Err(e) => {
                logging::error("session_claim", &e);
                discard_job(&job);
                continue;
            }
        };
        if !locked(&client)? {
            discard_job(&job);
            continue;
        }
        logging::configure(
            args.root.as_deref().unwrap_or(&setup.root),
            args.config.as_deref(),
            args.operation,
        );
        let mut response = (|| -> Result<_> {
            if !args.no_index
                && (args.mode == Mode::Start || args.idle.is_some())
                && setup.lang != "swift"
                && let Some(base) = args.root.as_deref()
                && watch
                    .as_mut()
                    .is_none_or(|w| w.base != base || !locked(&w.owner).unwrap_or(false))
            {
                if args.mode == Mode::Start {
                    // Foreground start needs both readiness signals. LSP initialization
                    // (especially rust-analyzer) can overlap the first index build.
                    return thread::scope(|scope| {
                        let watcher = scope.spawn(|| Watch::start(base, true));
                        let response = execute(&setup, &mut cached, &client, &args);
                        watch = Some(
                            watcher
                                .join()
                                .map_err(|_| anyhow::anyhow!("watcher startup panicked"))?
                                .context("cannot watch project, use --no-index for LSP only")?,
                        );
                        response
                    });
                }
                watch = Watch::start(base, false).ok();
            }
            execute(&setup, &mut cached, &client, &args)
        })()
        .inspect_err(|e| logging::error("worker_request", e))
        .map_err(|e| format!("{e:#}"));
        if let Ok(batch) = &mut response
            && args.mode == Mode::Start
            && let Some((stamp, p)) = &mut cached
        {
            monitor = Monitor::new(&args, &setup);
            // Only an explicit indexed foreground start owns a terminal-length lease.
            terminal_watch = setup.terminal.is_some() && monitor.is_some() && watch.is_some();
            p.server.client = Some(client.try_clone()?);
            if let Err(e) = query::semantic::try_warm(p, stamp, &args) {
                logging::error("semantic_index", &e);
                batch.partial = true;
            }
            p.server.client = None;
        }
        if cached
            .as_ref()
            .is_some_and(|(_, project)| !project.server.reusable)
        {
            cached.take();
        }
        if !locked(&client)? {
            discard_job(&job);
            continue;
        }
        let pending = job.join("output");
        let bytes = serde_json::to_vec(&response)?;
        if let Err(error) =
            fs::write(&pending, bytes).and_then(|_| fs::rename(pending, job.join("reply")))
        {
            if error.kind() != std::io::ErrorKind::NotFound {
                return Err(error.into());
            }
            discard_job(&job);
            continue;
        }
        if response.is_err() {
            continue;
        }
        if args.mode == Mode::Start {
            if args.enrich {
                plan = Some(enrich::Plan::new(args));
            }
            warming.push(client);
        }
        since = Instant::now();
    }
    Ok(())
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
            m.update(&setup, &mut None).is_err(),
            "failed publication must remain retryable"
        );
    }
}
