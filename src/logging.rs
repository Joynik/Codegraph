//! Best-effort error events. Only fixed labels and numeric fields reach disk.
use super::*;
use anyhow::Context;
use std::{
    fs::OpenOptions,
    io::Write,
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
    time::{SystemTime, UNIX_EPOCH},
};

const LIMIT: u64 = 1024 * 1024;
static PROJECT: std::sync::Mutex<Option<(PathBuf, Option<PathBuf>)>> = std::sync::Mutex::new(None);

use std::sync::atomic::{AtomicU64, Ordering};
static OPERATION: AtomicU64 = AtomicU64::new(0);
pub fn new_operation() -> u64 {
    let id = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos() as u64
        ^ ((std::process::id() as u64) << 32);
    OPERATION.store(id, Ordering::Relaxed);
    id
}
pub fn configure(base: &Path, explicit: Option<&Path>, operation: u64) {
    OPERATION.store(operation, Ordering::Relaxed);
    if let Ok(mut project) = PROJECT.lock() {
        *project = Some((base.to_owned(), explicit.map(Path::to_owned)));
    }
}

fn directory() -> Option<PathBuf> {
    let (base, explicit) = PROJECT.lock().ok()?.clone()?;
    if !settings::options(&base, explicit.as_deref()).ok()?.logging {
        return None;
    }
    let logs = settings::state(&base).ok()?.join("logs");
    settings::private_dir(&logs).ok()?;
    Some(logs)
}
pub(crate) fn kind(error: &anyhow::Error) -> &'static str {
    use std::io::ErrorKind;
    if let Some(e) = error.downcast_ref::<std::io::Error>() {
        return match e.kind() {
            ErrorKind::NotFound => "not_found",
            ErrorKind::PermissionDenied => "permission_denied",
            ErrorKind::BrokenPipe => "broken_pipe",
            ErrorKind::TimedOut => "timeout",
            _ => "io",
        };
    }
    if error.downcast_ref::<serde_json::Error>().is_some() {
        return "json";
    }
    if error.downcast_ref::<toml::de::Error>().is_some() {
        return "configuration";
    }
    if let Some(rpc) = error.downcast_ref::<crate::lsp::RpcError>() {
        return rpc.kind();
    }
    if let Some(failure) = error.downcast_ref::<crate::lsp::Failure>() {
        return failure.kind();
    }
    match error.root_cause().to_string().as_str() {
        "workspace changed before semantic indexing" | "changed during semantic indexing" => {
            "workspace_changed"
        }
        "server changed before semantic indexing" | "server changed during startup" => {
            "server_changed"
        }
        "no definition provider" => "missing_definition_provider",
        "indexing incomplete" => "indexing_incomplete",
        "session timeout" => "timeout",
        "multiple candidate workspaces: use --lang, --root or FILE:LINE:COLUMN" => {
            "ambiguous_workspace"
        }
        "no matching document symbol; try FILE:LINE:COLUMN" => "symbol_not_found",
        "no matching source; specify --lang or FILE:LINE:COLUMN" => "source_not_found",
        "unsupported call hierarchy; use refs" => "unsupported_hierarchy",
        _ => "operation_failed",
    }
}
pub(crate) fn error(stage: &'static str, e: &anyhow::Error) {
    if let Some(path) = directory() {
        let _ = append(&path, stage, kind(e), None);
    }
}

#[derive(serde::Serialize)]
pub(crate) struct Rpc {
    pub language: &'static str,
    pub method: &'static str,
    pub elapsed_ms: u128,
    pub limit_ms: u128,
    pub remaining_ms: u128,
    pub request_id: u64,
    pub rpc_code: Option<i64>,
    pub attempt: u8,
    pub indexing: bool,
}
pub(crate) fn rpc(details: Rpc, e: &anyhow::Error) {
    if let Some(path) = directory() {
        let _ = append(&path, "lsp_request", kind(e), Some(details));
    }
}
fn append(dir: &Path, stage: &str, kind: &str, rpc: Option<Rpc>) -> Result<()> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)?;
    let lock = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(dir)?;
    // SAFETY: geteuid has no preconditions.
    let uid = unsafe { libc::geteuid() };
    let meta = lock.metadata()?;
    ensure!(
        meta.uid() == uid && meta.mode() & 0o022 == 0,
        "untrusted log directory"
    );
    lock.try_lock()?;
    let path = dir.join("errors.jsonl");
    let open = || {
        OpenOptions::new()
            .create(true)
            .append(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(&path)
    };
    let mut file = open()?;
    let meta = file.metadata()?;
    ensure!(
        meta.is_file() && meta.uid() == uid && meta.mode() & 0o077 == 0 && meta.nlink() == 1,
        "untrusted log file"
    );
    let mut event = json!({
        "timestamp_ms":SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis(),
        "operation_id":OPERATION.load(Ordering::Relaxed),"pid":std::process::id(),"version":env!("CARGO_PKG_VERSION"),"stage":stage,"kind":kind
    });
    if let Some(details) = rpc
        && let Value::Object(fields) = serde_json::to_value(details)?
    {
        event
            .as_object_mut()
            .context("missing event")?
            .extend(fields);
    }
    let mut line = serde_json::to_vec(&event)?;
    line.push(b'\n');
    if meta.len() + line.len() as u64 > LIMIT {
        let previous = dir.join("errors.1.jsonl");
        if let Ok(m) = previous.symlink_metadata() {
            ensure!(
                m.is_file() && m.uid() == uid && m.mode() & 0o077 == 0 && m.nlink() == 1,
                "invalid archive"
            );
        }
        fs::rename(&path, previous)?;
        file = OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(path)?;
    }
    file.write_all(&line)?;
    Ok(())
}
