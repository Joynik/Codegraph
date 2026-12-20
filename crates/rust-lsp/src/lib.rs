use anyhow::{Result, bail};
use codegraph_api::Adapter;
use serde_json::{Value, json};
use std::{path::Path, time::Duration};
pub trait Initialization {
    fn waits_for_status(&self) -> bool;
    fn options(&self) -> Value;
}
impl Initialization for Adapter {
    fn waits_for_status(&self) -> bool {
        *self == ADAPTER
    }
    fn options(&self) -> Value {
        if *self == ADAPTER {
            json!({"checkOnSave":false,"cargo":{"buildScripts":{"enable":false}},"procMacro":{"enable":false}})
        } else {
            Value::Null
        }
    }
}

// Coalesce repeated startup failures across short-lived CLI clients. The key
// changes immediately when the binary, arguments or wrapper script changes.
pub fn connect<T>(
    dir: &Path,
    root: &Path,
    identity: Option<u64>,
    timeout: u64,
    stamp: u64,
    attempt: impl FnOnce() -> Result<T>,
    log: impl FnOnce(&anyhow::Error),
) -> Result<T> {
    use std::{
        fs,
        hash::{Hash, Hasher},
        io::{Read, Write},
        os::unix::fs::OpenOptionsExt,
    };
    let path = dir.join("rust-start-failure");
    let mut hash = xxhash_rust::xxh3::Xxh3::new();
    (root, identity, timeout, stamp).hash(&mut hash);
    let key = hash.finish().to_le_bytes();
    let mut previous = [0; 8];
    if path.symlink_metadata().is_ok_and(|m| {
        m.is_file()
            && m.len() == 8
            && m.modified()
                .is_ok_and(|t| t.elapsed().is_ok_and(|age| age < Duration::from_secs(3)))
    }) && fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(&path)
        .and_then(|mut f| f.read_exact(&mut previous))
        .is_ok()
        && previous == key
    {
        bail!("recent Rust server startup failure, retry shortly");
    }
    attempt().inspect_err(|_| {
        let record = || -> std::io::Result<()> {
            let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
            tmp.write_all(&key)?;
            tmp.persist(path)?;
            Ok(())
        };
        if let Err(e) = record() {
            log(&e.into());
        }
    })
}

pub fn policy() -> codegraph_server_policy::Policy {
    codegraph_server_policy::Policy {
        probe_resolved: true,
        supplement_aliases: true,
        workspace_members: Some(codegraph_rust_project::membership::members),
        shared_owner: true,
        default_command: &["rust-analyzer"],
        startup_file: Some("Cargo.lock"),
        offline: true,
        session_env: &["HOME"],
        restart_file: Some("build.rs"),
        occurrences: Some((256, &["identifier", "field_identifier"])),
        ..Default::default()
    }
}

pub const ADAPTER: Adapter = Adapter::named("rust-analyzer");

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
