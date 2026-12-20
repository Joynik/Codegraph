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
    setup: Option<Setup>,
) -> Result<(Child, Option<tempfile::TempDir>)> {
    let program = cmd.first().context("empty server command")?;
    let mut command = Command::new(program);
    let cache = setup
        .map(|f| f(program, &mut command))
        .transpose()?
        .flatten();
    let child = command
        .args(&cmd[1..])
        .current_dir(root)
        .process_group(0)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .with_context(|| format!("start {program}"))?;
    Ok((child, cache))
}
