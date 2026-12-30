//! Bounded worker process for providers implementing the Native protocol.
pub mod process;
pub mod session;
use anyhow::{Result, ensure};
use codegraph_api::{NativeDelta, NativeInput};
use std::{
    io::{BufReader, BufWriter, Seek},
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};
pub fn execute(
    bin: &Path,
    base: &Path,
    roots: &[PathBuf],
    request: &NativeInput,
    timeout: u64,
    limit: u64,
) -> Result<NativeDelta> {
    let output = launch(
        bin,
        base,
        roots,
        Input::Prepared(request),
        timeout,
        limit,
        &[],
    )?;
    Ok(serde_json::from_reader(BufReader::new(output))?)
}

pub fn graph(
    bin: &Path,
    base: &Path,
    roots: &[PathBuf],
    timeout: u64,
    limit: u64,
    env: &[(&str, String)],
) -> Result<codegraph_api::NativeGraph> {
    let output = launch(bin, base, roots, Input::Workspace, timeout, limit, env)?;
    Ok(serde_json::from_reader(BufReader::new(output))?)
}

/// Analyze exactly the paths selected by project discovery. No syntax facts are sent.
pub fn graph_files(
    bin: &Path,
    base: &Path,
    files: &[&Path],
    timeout: u64,
    limit: u64,
    env: &[(&str, String)],
) -> Result<codegraph_api::NativeGraph> {
    let output = launch(
        bin,
        base,
        &[base.to_owned()],
        Input::Files(files),
        timeout,
        limit,
        env,
    )?;
    Ok(serde_json::from_reader(BufReader::new(output))?)
}

enum Input<'a> {
    Workspace,
    Prepared(&'a NativeInput),
    Files(&'a [&'a Path]),
}

fn launch(
    bin: &Path,
    base: &Path,
    roots: &[PathBuf],
    request: Input<'_>,
    timeout: u64,
    limit: u64,
    env: &[(&str, String)],
) -> Result<std::fs::File> {
    let mut input = BufWriter::new(tempfile::tempfile()?);
    match request {
        Input::Prepared(data) => serde_json::to_writer(&mut input, data)?,
        Input::Files(paths) => serde_json::to_writer(&mut input, paths)?,
        Input::Workspace => (),
    }
    let mut input = input.into_inner()?;
    input.rewind()?;
    let mut output = tempfile::tempfile()?;
    let mut command = Command::new(bin);
    if !matches!(request, Input::Prepared(_)) {
        command
            .env_remove("CODEGRAPH_NATIVE_CHILD")
            .envs(env.iter().map(|(k, v)| (*k, v)));
    }
    command
        .current_dir(base)
        .arg(if matches!(request, Input::Prepared(_)) {
            "--prepared"
        } else {
            "--graph"
        })
        .arg(
            roots
                .first()
                .ok_or_else(|| anyhow::anyhow!("missing native workspace"))?,
        )
        .args(&roots[1..])
        .stdin(input)
        .stdout(output.try_clone()?);
    let status = process::run(
        &mut command,
        Duration::from_secs(timeout),
        Duration::from_millis(25),
        || Ok(output.metadata()?.len() <= limit),
    )?;
    ensure!(status.success(), "Native analysis failed");
    ensure!(output.metadata()?.len() <= limit, "Native result too large");
    output.rewind()?;
    Ok(output)
}

/// Run a provider's dependency tool without exposing its raw output or prompting.
/// The temporary directory can hold a disposable resolver lockfile.
pub fn dependency_command(
    timeout: Duration,
    capture_stdout: bool,
    prepare: impl FnOnce(&Path) -> Result<Command>,
) -> Result<std::process::Output> {
    use std::io::Read;
    use std::process::Stdio;
    let dir = tempfile::tempdir()?;
    let mut command = prepare(dir.path())?;
    ensure!(!timeout.is_zero(), "dependency check timed out");
    let mut output = tempfile::tempfile()?;
    let mut errors = tempfile::tempfile()?;
    command
        .stdin(Stdio::null())
        .stdout(if capture_stdout {
            Stdio::from(output.try_clone()?)
        } else {
            Stdio::null()
        })
        .stderr(errors.try_clone()?);
    let status = process::run(&mut command, timeout, Duration::from_millis(10), || {
        Ok(errors.metadata()?.len() <= 1024 * 1024 && output.metadata()?.len() <= 65536)
    })?;
    let mut result = std::process::Output {
        status,
        stdout: Vec::new(),
        stderr: Vec::new(),
    };
    if status.success() && capture_stdout {
        output.rewind()?;
        output.take(65536).read_to_end(&mut result.stdout)?;
    } else if !status.success() {
        errors.rewind()?;
        errors.take(65536).read_to_end(&mut result.stderr)?;
    }
    Ok(result)
}
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
