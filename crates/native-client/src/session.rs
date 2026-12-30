//! One outstanding graph request per worker. Any failed exchange consumes
//! the session so that a late reply can never satisfy a subsequent request.
use crate::process;
use anyhow::{Context, Result, ensure};
use codegraph_api::NativeGraph;
use std::{
    io::{self, Read, Write},
    os::{fd::AsRawFd, unix::process::CommandExt},
    path::Path,
    process::{Child, Command, Stdio},
};

pub struct Session(Child);

impl Session {
    pub fn start(bin: &Path, root: &Path, env: &[(&str, String)]) -> Result<Self> {
        process::check()?;
        let child = Command::new(bin)
            .current_dir(root)
            .env_remove("CODEGRAPH_NATIVE_CHILD")
            .envs(env.iter().map(|(k, v)| (*k, v)))
            .arg("--watch")
            .arg(root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .process_group(0)
            .spawn()?;
        let worker = Self(child);
        nonblocking(worker.0.stdin.as_ref().context("missing Native input")?)?;
        nonblocking(worker.0.stdout.as_ref().context("missing Native output")?)?;
        Ok(worker)
    }

    /// Use the caller's process scope for both deadline and cancellation.
    pub fn graph(self, files: &[&Path], limit: u64) -> Result<(Self, NativeGraph)> {
        self.exchange(files, limit, |frame| Ok(serde_json::from_slice(frame)?))
    }

    /// Decode one bounded response before allowing the session to be reused.
    pub fn exchange<T>(
        mut self,
        files: &[&Path],
        limit: u64,
        decode: impl FnOnce(&[u8]) -> Result<T>,
    ) -> Result<(Self, T)> {
        let mut frame = serde_json::to_vec(files)?;
        frame.push(b'\n');
        let input = self.0.stdin.as_mut().context("missing Native input")?;
        let mut remaining = frame.as_slice();
        while !remaining.is_empty() {
            let count = transfer(input, libc::POLLOUT, |pipe| pipe.write(remaining))?;
            remaining = &remaining[count..];
        }
        let output = self.0.stdout.as_mut().context("missing Native output")?;
        frame.clear();
        let mut chunk = [0; 16384];
        loop {
            let count = transfer(output, libc::POLLIN, |pipe| pipe.read(&mut chunk))?;
            ensure!(
                (frame.len() + count) as u64 <= limit,
                "Native result too large"
            );
            frame.extend_from_slice(&chunk[..count]);
            if chunk[..count].contains(&b'\n') {
                ensure!(frame.last() == Some(&b'\n'), "invalid Native frame");
                let graph = decode(&frame)?;
                process::check()?;
                return Ok((self, graph));
            }
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        // SAFETY: this child leads its own process group and has not been reaped.
        unsafe { libc::kill(-(self.0.id() as i32), libc::SIGKILL) };
        let _ = self.0.wait();
    }
}

fn nonblocking(pipe: &impl AsRawFd) -> io::Result<()> {
    let fd = pipe.as_raw_fd();
    // SAFETY: both operations use a live, exclusively owned pipe descriptor.
    unsafe {
        let flags = libc::fcntl(fd, libc::F_GETFL);
        if flags == -1 || libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) == -1 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

fn transfer<P: AsRawFd>(
    pipe: &mut P,
    events: libc::c_short,
    mut action: impl FnMut(&mut P) -> io::Result<usize>,
) -> Result<usize> {
    let mut fd = libc::pollfd {
        fd: pipe.as_raw_fd(),
        events,
        revents: 0,
    };
    loop {
        process::check()?;
        match action(pipe) {
            Ok(0) => anyhow::bail!("Native worker disconnected"),
            Ok(n) => return Ok(n),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => (),
            Err(e) => return Err(e.into()),
        }
        // SAFETY: fd describes one borrowed pipe for the duration of poll.
        if unsafe { libc::poll(&mut fd, 1, 25) } < 0 {
            let err = io::Error::last_os_error();
            if err.kind() != io::ErrorKind::Interrupted {
                return Err(err.into());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::PermissionsExt, time::Duration};

    fn worker(script: &str) -> (tempfile::TempDir, Session) {
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("fake");
        fs::write(&bin, format!("#!/bin/sh\n{script}\n")).unwrap();
        fs::set_permissions(&bin, fs::Permissions::from_mode(0o700)).unwrap();
        let session = Session::start(&bin, dir.path(), &[]).unwrap();
        (dir, session)
    }

    #[test]
    fn oversized_reply_is_rejected_before_eof() {
        let _scope = process::scope(Some(Duration::from_secs(5)), || false);
        let (_dir, session) = worker("read -r line; echo '1234567890'; read -r next");
        let result = session.graph(&[], 8);
        assert!(result.err().unwrap().to_string().contains("too large"));
    }

    #[test]
    fn interrupted_read_reaps_the_worker() {
        let (_dir, session) = worker("read -r line; read -r next");
        let pid = session.0.id() as i32;
        let checks = std::cell::Cell::new(0);
        let _scope = process::scope(Some(Duration::from_secs(5)), move || {
            checks.set(checks.get() + 1);
            checks.get() > 2
        });
        let result = session.graph(&[], 4096);
        assert!(result.err().unwrap().to_string().contains("interrupted"));
        // SAFETY: signal zero checks for presence without sending a signal.
        assert_eq!(unsafe { libc::kill(pid, 0) }, -1);
    }
}
