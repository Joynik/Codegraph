use super::*;
impl Drop for Server {
    fn drop(&mut self) {
        self.client = None;
        if self.reusable && !self.cancelled() {
            self.deadline = Instant::now() + Duration::from_millis(200);
            if self.exchange("shutdown", &Value::Null).is_ok()
                && self.send(json!({"method":"exit"})).is_ok()
            {
                // EOF acknowledges exit. Keep the leader unreaped until group cleanup.
                let _ = self.output.recv_timeout(Duration::from_millis(100));
            }
        }
        // The child owns a new process group. Never signal the caller's group.
        let group = -(self.child.id() as i32);
        // SAFETY: kill only takes integer arguments. The child is still unreaped.
        unsafe {
            libc::kill(group, libc::SIGTERM);
        }
        let _ = self.output.recv_timeout(Duration::from_millis(30));
        // SAFETY: the leader is still unreaped and owns the process group.
        unsafe {
            libc::kill(group, libc::SIGKILL);
        }
        let _ = self.child.wait();
    }
}
pub(super) fn spawn(
    cmd: &[String],
    root: &Path,
    language: &str,
) -> Result<(Child, Option<tempfile::TempDir>)> {
    let program = cmd.first().context("empty server command")?;
    let mut command = Command::new(program);
    // ty extracts vendored stubs to its cache. Sandboxes may allow reads
    // but silently lose external definitions when extraction fails.
    let mut ty_cache = None;
    if language == "python" && Path::new(program).file_name().is_some_and(|s| s == "ty") {
        let normal = std::env::var_os("XDG_CACHE_HOME")
            .map(std::path::PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| Path::new(&h).join(".cache")));
        if normal.is_none_or(|dir| {
            let path = dir.join("ty/vendored");
            let parent = path.ancestors().find(|p| p.is_dir()).unwrap_or(&dir);
            tempfile::tempfile_in(parent).is_err()
        }) {
            let tmp = tempfile::Builder::new().prefix("codegraph-ty-").tempdir()?;
            command.env("XDG_CACHE_HOME", tmp.path());
            ty_cache = Some(tmp);
        }
    }
    let child = command
        .args(&cmd[1..])
        .current_dir(root)
        .process_group(0)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .with_context(|| format!("start {program}"))?;
    Ok((child, ty_cache))
}
