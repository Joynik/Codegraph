//! Shared budget for synchronous provider discovery and analysis.
use anyhow::{Result, ensure};
use std::{
    cell::RefCell,
    os::unix::process::CommandExt,
    process::{Command, ExitStatus},
    time::{Duration, Instant},
};
type Stop = Box<dyn Fn() -> bool>;
thread_local! {
 static STOP:RefCell<Option<Stop>>=const{RefCell::new(None)};
 static BUDGET:RefCell<Option<(Instant,Duration)>>=const{RefCell::new(None)};
}
#[must_use]
pub struct Scope(Option<Stop>, Option<(Instant, Duration)>);
impl Drop for Scope {
    fn drop(&mut self) {
        STOP.replace(self.0.take());
        BUDGET.replace(self.1);
    }
}
pub fn scope(timeout: Option<Duration>, stop: impl Fn() -> bool + 'static) -> Scope {
    Scope(
        STOP.replace(Some(Box::new(stop))),
        BUDGET.replace(timeout.map(|t| (Instant::now(), t))),
    )
}
pub fn cancelled() -> bool {
    STOP.with_borrow(|s| s.as_ref().is_some_and(|f| f()))
}
pub fn check() -> Result<()> {
    ensure!(!cancelled(), "analysis interrupted");
    ensure!(
        !BUDGET.with_borrow(|b| b.is_some_and(|(start, t)| start.elapsed() >= t)),
        "analysis timed out"
    );
    Ok(())
}
pub fn run(
    cmd: &mut Command,
    timeout: Duration,
    interval: Duration,
    within_limit: impl Fn() -> std::io::Result<bool>,
) -> Result<ExitStatus> {
    check()?;
    let start = Instant::now();
    let mut child = cmd.process_group(0).spawn()?;
    let result = (|| loop {
        check()?;
        ensure!(
            start.elapsed() < timeout && within_limit()?,
            "analysis exceeded its budget"
        );
        if let Some(status) = child.try_wait()? {
            return Ok(status);
        }
        std::thread::sleep(interval);
    })();
    if result.is_err() {
        // SAFETY: child is unreaped and leads its own process group.
        unsafe {
            libc::kill(-(child.id() as i32), libc::SIGKILL);
        }
        let _ = child.wait();
    }
    result
}
