//! Use a private lockfile on Cargo 1.97+ and fail closed on older toolchains.
use anyhow::Result;
use std::{path::Path, process::Command, time::Duration};

fn reason(stderr: &str) -> String {
    let detail = if stderr.contains("lock file") || stderr.contains("lockfile") {
        "missing or stale Cargo.lock"
    } else if stderr.contains("offline") || stderr.contains("no matching package") {
        "uncached or unavailable dependency"
    } else if stderr.contains("manifest") {
        "invalid or missing manifest"
    } else if stderr.contains("network") || stderr.contains("download") {
        "registry or network unavailable"
    } else {
        "dependency resolution failed"
    };
    // Only report a package identifier. Registry URLs may embed access tokens.
    let package = stderr.lines().find_map(|l| {
        ["failed to get `", "download `", "package named `"]
            .iter()
            .find_map(|prefix| {
                let name = l
                    .split_once(prefix)?
                    .1
                    .split_once('`')?
                    .0
                    .split_whitespace()
                    .next()?;
                (name.len() <= 128
                    && name
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_')))
                .then_some(name)
            })
    });
    match package {
        Some(name) => format!("{detail} ({name})"),
        None => detail.to_owned(),
    }
}

pub(super) fn check(root: &Path, fetch: bool, timeout: Duration) -> Result<Option<String>> {
    let start = std::time::Instant::now();
    let version = codegraph_native_client::dependency_command(timeout, true, |_| {
        let mut cmd = Command::new("cargo");
        cmd.current_dir(root).arg("--version");
        Ok(cmd)
    })?;
    anyhow::ensure!(version.status.success(), "cargo --version failed");
    let private = String::from_utf8_lossy(&version.stdout)
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.split_once('.'))
        .and_then(|(major, tail)| {
            Some((
                major.parse::<u32>().ok()?,
                tail.split('.').next()?.parse::<u32>().ok()?,
            ))
        })
        .is_some_and(|v| v >= (1, 97));
    let output = codegraph_native_client::dependency_command(
        timeout.saturating_sub(start.elapsed()),
        false,
        |tmp| {
            let mut cmd = Command::new("cargo");
            cmd.current_dir(root).env("GIT_TERMINAL_PROMPT", "0");
            if fetch {
                cmd.arg("fetch").env("CARGO_NET_OFFLINE", "false");
            } else {
                cmd.args(["metadata", "--offline", "--format-version", "1"]);
            }
            if private {
                let lock = root.join("Cargo.lock");
                let copy = tmp.join("Cargo.lock");
                if lock.is_file() {
                    std::fs::copy(lock, &copy)?;
                }
                cmd.env("CARGO_RESOLVER_LOCKFILE_PATH", copy);
            } else {
                cmd.arg("--locked");
            }
            Ok(cmd)
        },
    )?;
    Ok((!output.status.success()).then(|| reason(&String::from_utf8_lossy(&output.stderr))))
}

#[test]
fn diagnostics_do_not_echo_source_urls() {
    assert_eq!(
        reason(
            "failed to get `demo` as a dependency\ncan't checkout from https://secret.invalid in offline mode"
        ),
        "uncached or unavailable dependency (demo)"
    );
}
