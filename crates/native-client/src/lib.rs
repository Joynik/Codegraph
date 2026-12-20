//! Bounded worker process for providers implementing the Native protocol.
use anyhow::{Result, bail, ensure};
use codegraph_api::{NativeDelta, NativeInput};
use std::{
    io::{BufReader, BufWriter, Seek},
    os::unix::process::CommandExt,
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, Instant},
};
pub fn execute(
    bin: &Path,
    base: &Path,
    roots: &[PathBuf],
    request: &NativeInput,
    timeout: u64,
    limit: u64,
) -> Result<NativeDelta> {
    let mut input = BufWriter::new(tempfile::tempfile()?);
    serde_json::to_writer(&mut input, request)?;
    let mut input = input.into_inner()?;
    input.rewind()?;
    let mut output = tempfile::tempfile()?;
    let mut child = Command::new(bin)
        .current_dir(base)
        .process_group(0)
        .arg("--prepared")
        .arg(
            roots
                .first()
                .ok_or_else(|| anyhow::anyhow!("missing native workspace"))?,
        )
        .args(&roots[1..])
        .stdin(input)
        .stdout(output.try_clone()?)
        .spawn()?;
    let started = Instant::now();
    loop {
        if let Some(status) = child.try_wait()? {
            ensure!(status.success(), "Native analysis failed");
            break;
        }
        if started.elapsed() >= Duration::from_secs(timeout) || output.metadata()?.len() > limit {
            // SAFETY: the unreaped child leads its own process group.
            unsafe {
                libc::kill(-(child.id() as i32), libc::SIGKILL);
            }
            let _ = child.wait();
            bail!("Native analysis exceeded its budget");
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    ensure!(output.metadata()?.len() <= limit, "Native result too large");
    output.rewind()?;
    Ok(serde_json::from_reader(BufReader::new(output))?)
}

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
