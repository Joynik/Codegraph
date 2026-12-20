//! Native TypeScript discovery for both one-shot queries and reusable sessions.
use anyhow::{Context, Result, ensure};
use serde_json::Value;
use std::{
    io::Read,
    os::{
        fd::OwnedFd,
        unix::{fs::PermissionsExt, net::UnixStream, process::CommandExt},
    },
    path::Path,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

fn supported(version: &str) -> bool {
    version.split_once('.').is_some_and(|(major, rest)| {
        major.parse::<u32>().is_ok_and(|v| v >= 7)
            && rest
                .split('.')
                .next()
                .is_some_and(|v| v.parse::<u32>().is_ok())
    })
}

pub fn project(root: &Path) -> Option<String> {
    let bin = root.join("node_modules/.bin/tsc");
    let bin = bin.canonicalize().ok()?;
    if !bin.starts_with(root) {
        return None;
    }
    let meta = bin.metadata().ok()?;
    if !meta.is_file() || meta.permissions().mode() & 0o111 == 0 {
        return None;
    }
    // Trusted pnpm packages may link into a project-local store.
    let manifest = root
        .join("node_modules/typescript/package.json")
        .canonicalize()
        .ok()?;
    let data = codegraph_project::source::read(root, &manifest).ok()?;
    let package: Value = serde_json::from_str(&data).ok()?;
    supported(package["version"].as_str()?).then(|| bin.display().to_string())
}

pub fn system_path(root: &Path) -> Option<std::path::PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH")?)
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join("tsc"))
        .find(|p| {
            p.metadata()
                .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
                && !p.starts_with(root.join("node_modules"))
                && p.canonicalize()
                    .is_ok_and(|real| !real.starts_with(root.join("node_modules")))
        })
}

// A PATH shim can invoke a version manager. Bound the probe and never let it
// consume client input or keep the query waiting on an inherited output pipe.
fn system(root: &Path) -> Option<String> {
    let (mut output, writer) = UnixStream::pair().ok()?;
    // A shim may exit while a descendant still holds stdout open.
    output.set_nonblocking(true).ok()?;
    let bin = system_path(root)?;
    let mut child = Command::new(&bin)
        .arg("--version")
        .current_dir(root)
        .process_group(0)
        .stdin(Stdio::null())
        .stdout(OwnedFd::from(writer))
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => break,
            Ok(Some(_)) => return None,
            Ok(None) if started.elapsed() < Duration::from_secs(1) => {
                std::thread::sleep(Duration::from_millis(2))
            }
            _ => {
                // SAFETY: the unreaped child owns the new process group.
                unsafe {
                    libc::kill(-(child.id() as i32), libc::SIGKILL);
                }
                let _ = child.wait();
                return None;
            }
        }
    }
    let mut bytes = [0u8; 128];
    let count = output.read(&mut bytes).ok()?;
    let version = std::str::from_utf8(&bytes[..count])
        .ok()?
        .trim()
        .strip_prefix("Version ")?;
    supported(version).then(|| bin.display().to_string())
}

/// Resolve the executable without running the version probe during offline queries.
pub fn identity_command(
    root: &Path,
    trusted: bool,
    configured: Option<&[String]>,
) -> Option<Vec<String>> {
    if let Some(cmd) = configured {
        return Some(cmd.to_owned());
    }
    let binary = trusted
        .then(|| project(root))
        .flatten()
        .or_else(|| system_path(root)?.into_os_string().into_string().ok())?;
    Some(vec![binary, "--lsp".into(), "--stdio".into()])
}
pub fn command(
    root: &Path,
    prefer_project: bool,
    configured: Option<Vec<String>>,
) -> Result<Vec<String>> {
    if let Some(cmd) = configured {
        let program = cmd.first().context("empty TypeScript 7 server command")?;
        ensure!(
            !Path::new(program).ends_with("typescript-language-server"),
            "obsolete TypeScript server setting: remove the typescript override and install Microsoft TypeScript 7+"
        );
        return Ok(cmd);
    }
    if prefer_project && let Some(bin) = project(root) {
        return Ok(vec![bin, "--lsp".into(), "--stdio".into()]);
    }
    let bin=system(root).context("Microsoft TypeScript 7+ required for JavaScript and TypeScript. Install it with brew install typescript or npm install -g typescript@7")?;
    Ok(vec![bin, "--lsp".into(), "--stdio".into()])
}

pub fn policy() -> codegraph_server_policy::Policy {
    codegraph_server_policy::Policy {
        document_id: Some(document_id),
        probe_resolved: true,
        synthetic_tests: true,
        ..Default::default()
    }
}

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

pub fn is_standard_tsc(command: Option<&toml::Value>) -> bool {
    command.and_then(|v| v.as_array()).is_some_and(|args| {
        args.iter()
            .map(|v| v.as_str())
            .eq(["tsc", "--lsp", "--stdio"].map(Some))
    })
}

pub fn available(base: &Path, table: &toml::Table) -> bool {
    system_path(base).is_some()
        || (table
            .get("prefer_project_tsc")
            .and_then(|v| v.as_bool())
            .unwrap_or(true)
            && table
                .get("trusted_projects")
                .and_then(|v| v.as_array())
                .is_some_and(|paths| {
                    paths
                        .iter()
                        .filter_map(|v| v.as_str())
                        .any(|s| Path::new(s).canonicalize().is_ok_and(|p| p == base))
                })
            && project(base).is_some())
}
pub fn trusted(root: &Path, prefer: bool, paths: &[std::path::PathBuf]) -> bool {
    prefer
        && paths
            .iter()
            .any(|p| p.is_absolute() && p.canonicalize().is_ok_and(|path| path == root))
}

fn document_id(file: &Path) -> Option<&'static str> {
    Some(match file.extension().and_then(|x| x.to_str()) {
        Some("jsx") => "javascriptreact",
        Some("js" | "cjs" | "mjs") => "javascript",
        Some("tsx") => "typescriptreact",
        _ => return None,
    })
}
