//! Best-effort error events. Only fixed labels and numeric fields reach disk.
use super::*;
use anyhow::Context;
use std::{
    fs::OpenOptions,
    io::{Read, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
    time::{SystemTime, UNIX_EPOCH},
};

const LIMIT: u64 = 1024 * 1024;
#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct Settings {
    enabled: bool,
    directory: Option<PathBuf>,
}
#[derive(PartialEq)]
struct Revision(PathBuf, u64, u64, i64, i64);
struct CachedSettings(Revision, Option<PathBuf>);
fn directory() -> Option<PathBuf> {
    static CACHE: std::sync::Mutex<Option<CachedSettings>> = std::sync::Mutex::new(None);
    let config = settings::global()?;
    let m = config.metadata().ok()?;
    let revision = Revision(config.clone(), m.dev(), m.ino(), m.ctime(), m.ctime_nsec());
    let mut cache = CACHE.lock().ok()?;
    if let Some(CachedSettings(previous, value)) = cache.as_ref()
        && *previous == revision
    {
        return value.clone();
    }
    let value = read_directory(&config);
    *cache = Some(CachedSettings(revision, value.clone()));
    value
}
fn read_directory(config: &Path) -> Option<PathBuf> {
    let mut text = String::new();
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(config)
        .ok()?;
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    file.take(65537).read_to_string(&mut text).ok()?;
    if text.len() > 65536 {
        return None;
    }
    let options: Settings = toml::from_str::<toml::Table>(&text)
        .ok()?
        .remove("logging")?
        .try_into()
        .ok()?;
    if !options.enabled {
        return None;
    }
    let path = options.directory.unwrap_or(config.parent()?.join("logs"));
    let path = if let Ok(tail) = path.strip_prefix("~") {
        PathBuf::from(std::env::var_os("HOME")?).join(tail)
    } else {
        path
    };
    path.is_absolute().then_some(path)
}
fn kind(error: &anyhow::Error) -> &'static str {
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
    if let Some(failure) = error.downcast_ref::<crate::lsp::Failure>() {
        return failure.kind();
    }
    match error.root_cause().to_string().as_str() {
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
        "pid":std::process::id(),"version":env!("CARGO_PKG_VERSION"),"stage":stage,"kind":kind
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
