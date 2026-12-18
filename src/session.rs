//! Local requests use atomic file publication. No network or socket permission is needed.
//! Only the launching CLI supplies the server command, through the worker's inherited stdin.
use super::*;
use std::{
    fs::{File, TryLockError},
    hash::{DefaultHasher, Hash, Hasher},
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
}
const POLL: Duration = Duration::from_millis(20);
type Reply = std::result::Result<query::Report, String>;

fn endpoint(setup: &Setup) -> Result<PathBuf> {
    let mut hash = DefaultHasher::new();
    let exe = std::env::current_exe()?;
    (exe.metadata()?.modified()?, exe, setup).hash(&mut hash);
    // Codex prepends a new helper directory on each shell call.
    // Keep all real tool directories in order, including any that supply the server.
    let program = setup.cmd.first().context("empty server command")?;
    for path in std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()) {
        if path.parent().is_some_and(|p| p.ends_with("tmp/arg0-macos"))
            && path
                .file_name()
                .is_some_and(|n| n.to_string_lossy().starts_with("codex-arg0"))
            && (Path::new(program).is_absolute() || !path.join(program).is_file())
        {
            continue;
        }
        path.hash(&mut hash);
    }
    for key in [
        "CODEX_THREAD_ID",
        "CODEX_SANDBOX_NETWORK_DISABLED",
        "VIRTUAL_ENV",
        "RUSTUP_TOOLCHAIN",
    ] {
        std::env::var_os(key).hash(&mut hash);
    }
    let dir = std::env::temp_dir().join(format!(".codegraph-{:016x}", hash.finish()));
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
    for file in ["pending", "request", "client.lock", "output", "reply"] {
        let _ = fs::remove_file(job.join(file));
    }
    let _ = fs::remove_dir(job);
}
fn start(setup: &Setup) -> Result<()> {
    let mut child = Command::new(std::env::current_exe()?)
        .arg("--session-worker")
        .process_group(0)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    serde_json::to_writer(child.stdin.take().context("worker stdin")?, setup)?;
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
fn submit(setup: &Setup, args: &Args) -> Result<Reply> {
    let dir = endpoint(setup)?;
    let job = tempfile::Builder::new().prefix("job-").tempdir_in(&dir)?;
    let worker = File::open(&dir)?;
    let client = File::create_new(job.path().join("client.lock"))?;
    client.lock()?;
    fs::write(job.path().join("pending"), serde_json::to_vec(args)?)?;
    let request = job.path().join("request");
    let reply = job.path().join("reply");
    fs::rename(job.path().join("pending"), &request)?;
    let deadline = Instant::now() + Duration::from_secs(args.timeout + 1);
    let mut started = false;
    loop {
        if reply.try_exists()? {
            return Ok(serde_json::from_slice(&fs::read(reply)?)?);
        }
        if !locked(&worker)? {
            if reply.try_exists()? {
                continue;
            }
            ensure!(
                !started && request.try_exists()?,
                "worker exited during request"
            );
            start(setup)?;
            started = true;
        }
        if Instant::now() >= deadline {
            return Ok(Err("session timeout".into()));
        }
        thread::sleep(POLL);
    }
}
pub fn request(root: &Path, lang: &str, cmd: &[String], args: &Args) -> Result<query::Report> {
    let setup = Setup {
        root: root.into(),
        lang: lang.into(),
        cmd: cmd.to_vec(),
        idle: args.idle,
    };
    match submit(&setup, args) {
        Ok(response) => response.map_err(anyhow::Error::msg),
        Err(e) => {
            eprintln!("session unavailable ({e:#}); using one-shot server");
            Ok(Project::start(root, lang, cmd, args.timeout, None)?.batch(args))
        }
    }
}

fn execute(
    setup: &Setup,
    cached: &mut Option<(u64, Project)>,
    client: &File,
    args: &Args,
) -> Result<query::Report> {
    ensure!((1..=600).contains(&args.timeout), "invalid timeout");
    let stamp = workspace::stamp(&setup.root)?;
    if cached.as_ref().is_none_or(|(old, _)| *old != stamp) {
        drop(cached.take());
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
    } else if let Some((_, project)) = cached {
        project.server.client = Some(client.try_clone()?);
        project.server.reset_deadline(args.timeout);
    }
    let project = &mut cached.as_mut().context("no server")?.1;
    let result = project.batch(args);
    project.server.client = None;
    Ok(result)
}

fn next_job(dir: &Path) -> Result<Option<PathBuf>> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        if !entry.file_name().to_string_lossy().starts_with("job-") || !entry.file_type()?.is_dir()
        {
            continue;
        }
        let path = entry.path();
        if path.join("request").try_exists()? {
            return Ok(Some(path));
        }
    }
    Ok(None)
}

pub fn serve() -> Result<()> {
    let setup: Setup = serde_json::from_reader(std::io::stdin().lock())?;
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
    let mut since = Instant::now();
    let mut cached: Option<(u64, Project)> = None;
    while since.elapsed() < idle {
        if cached.as_ref().is_some_and(|(_, p)| p.server.cancelled()) {
            break;
        }
        let Some(job) = next_job(&dir)? else {
            thread::sleep(POLL);
            continue;
        };
        let client = File::open(job.join("client.lock"))?;
        let request = job.join("request");
        let args: Args = serde_json::from_slice(&fs::read(&request)?)?;
        fs::remove_file(request)?;
        if !locked(&client)? {
            discard_job(&job);
            continue;
        }
        let response = execute(&setup, &mut cached, &client, &args).map_err(|e| format!("{e:#}"));
        if !locked(&client)? {
            discard_job(&job);
            break;
        }
        let pending = job.join("output");
        fs::write(&pending, serde_json::to_vec(&response)?)?;
        fs::rename(pending, job.join("reply"))?;
        if !response.as_ref().is_ok_and(|r| r.errors.is_empty()) {
            break;
        }
        since = Instant::now();
    }
    Ok(())
}
