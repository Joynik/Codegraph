//! A short-lived process owns one immutable workspace and server command.
//! Requests carry query options only. Never launch commands supplied over the socket.
use super::*;
use std::{
    hash::{DefaultHasher, Hash, Hasher},
    io::{BufRead, BufReader, Read, Write},
    os::unix::{
        fs::{DirBuilderExt, MetadataExt},
        net::{UnixListener, UnixStream},
        process::CommandExt,
    },
    process::{Command, Stdio},
    time::{Duration, Instant},
};

#[derive(serde::Serialize, Deserialize)]
struct Setup {
    root: PathBuf,
    lang: String,
    cmd: Vec<String>,
    idle: u64,
}

fn endpoint(setup: &Setup) -> Result<PathBuf> {
    let mut hash = DefaultHasher::new();
    let exe = std::env::current_exe()?;
    (
        exe.metadata()?.modified()?,
        exe,
        &setup.root,
        &setup.lang,
        &setup.cmd,
        setup.idle,
        std::env::var_os("PATH"),
    )
        .hash(&mut hash);
    let dir = std::env::temp_dir().join("codegraph-sessions");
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
    Ok(dir.join(format!("{:x}", hash.finish())))
}
fn connect(setup: &Setup) -> Result<UnixStream> {
    let path = endpoint(setup)?;
    match UnixStream::connect(&path) {
        Ok(stream) => return Ok(stream),
        Err(e) if e.kind() == std::io::ErrorKind::ConnectionRefused => {
            fs::remove_file(&path)?;
        }
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
        _ => {}
    }
    let mut child = Command::new(std::env::current_exe()?)
        .arg("--session-worker")
        .process_group(0)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    serde_json::to_writer(child.stdin.take().context("worker stdin")?, setup)?;
    let mut ready = [0];
    child
        .stdout
        .take()
        .context("worker stdout")?
        .read_exact(&mut ready)?;
    Ok(UnixStream::connect(path)?)
}
pub fn request(root: &Path, lang: &str, cmd: &[String], args: &Args) -> Result<query::Report> {
    let setup = Setup {
        root: root.into(),
        lang: lang.into(),
        cmd: cmd.to_vec(),
        idle: args.idle,
    };
    let mut stream = match connect(&setup) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("session unavailable ({e}); using one-shot server");
            return Ok(Project::start(root, lang, cmd, args.timeout, None)?.batch(args));
        }
    };
    stream.set_read_timeout(Some(Duration::from_secs(args.timeout + 1)))?;
    serde_json::to_writer(&stream, args)?;
    stream.write_all(b"\n")?;
    let mut line = String::new();
    BufReader::new(stream).read_line(&mut line)?;
    let result: std::result::Result<query::Report, String> =
        serde_json::from_str(&line).context("session disconnected")?;
    result.map_err(anyhow::Error::msg)
}
struct Socket(PathBuf);
impl Drop for Socket {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}
pub fn serve() -> Result<()> {
    let setup: Setup = serde_json::from_reader(std::io::stdin().lock())?;
    ensure!((1..=300).contains(&setup.idle), "invalid idle period");
    let path = endpoint(&setup)?;
    let listener = UnixListener::bind(&path)?;
    let _cleanup = Socket(path);
    listener.set_nonblocking(true)?;
    std::io::stdout().write_all(&[1])?;
    std::io::stdout().flush()?;
    let idle = Duration::from_secs(setup.idle);
    let mut since = Instant::now();
    let mut cached: Option<(u64, Project)> = None;
    while since.elapsed() < idle {
        if cached.as_ref().is_some_and(|(_, p)| p.server.cancelled()) {
            break;
        }
        let (mut stream, _) = match listener.accept() {
            Ok(pair) => pair,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(25));
                continue;
            }
            Err(e) => return Err(e.into()),
        };
        stream.set_read_timeout(Some(Duration::from_secs(2)))?;
        stream.set_write_timeout(Some(Duration::from_secs(2)))?;
        let mut line = String::new();
        BufReader::new((&stream).take(1024 * 1024)).read_line(&mut line)?;
        let args: Args = serde_json::from_str(&line)?;
        ensure!((1..=600).contains(&args.timeout), "invalid timeout");
        let response = (|| -> Result<query::Report> {
            let stamp = workspace::stamp(&setup.root)?;
            if cached.as_ref().is_none_or(|(old, _)| *old != stamp) {
                drop(cached.take());
                cached = Some((
                    stamp,
                    Project::start(
                        &setup.root,
                        &setup.lang,
                        &setup.cmd,
                        args.timeout,
                        Some(stream.try_clone()?),
                    )?,
                ));
            } else if let Some((_, project)) = &mut cached {
                project.server.client = Some(stream.try_clone()?);
                project.server.reset_deadline(args.timeout);
            }
            let project = &mut cached.as_mut().context("no server")?.1;
            let result = project.batch(&args);
            project.server.client = None;
            Ok(result)
        })()
        .map_err(|e| format!("{e:#}"));
        let failed = !response.as_ref().is_ok_and(|r| r.errors.is_empty());
        serde_json::to_writer(&stream, &response)?;
        stream.write_all(b"\n")?;
        if failed {
            break;
        }
        since = Instant::now();
    }
    Ok(())
}
