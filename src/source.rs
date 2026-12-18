//! Common limits for discovery, parsing and LSP snippets.
use super::*;
use std::{
    io::Read,
    os::unix::fs::OpenOptionsExt,
    sync::{
        OnceLock,
        atomic::{AtomicUsize, Ordering},
    },
};
static SKIPPED: AtomicUsize = AtomicUsize::new(0);
pub static WARNING: OnceLock<fn()> = OnceLock::new();
pub fn warn() {
    if SKIPPED.fetch_add(1, Ordering::Relaxed) == 0 {
        eprintln!(
            "codegraph: incomplete coverage (unreadable, unsupported or oversized input). Run codegraph index --status for skipped files."
        );
        if let Some(log) = WARNING.get() {
            log()
        }
    }
}
pub fn optional<T, E>(v: std::result::Result<T, E>) -> Option<T> {
    v.map_err(|_| warn()).ok()
}
pub fn limit() -> u64 {
    static LIMIT: OnceLock<u64> = OnceLock::new();
    *LIMIT.get_or_init(|| {
        std::env::var("CODEGRAPH_MAX_FILE_MIB")
            .ok()
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(8)
            .clamp(1, 64)
            << 20
    })
}
pub fn read(root: &Path, path: &Path) -> Result<String> {
    ensure!(
        path.starts_with(root) && path.canonicalize()? == path,
        "source outside workspace"
    );
    let f = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .with_context(|| format!("read {}", path.display()))?;
    let m = f.metadata()?;
    let max = limit();
    ensure!(m.is_file() && m.len() <= max, "invalid or oversized source");
    let mut data = Vec::new();
    f.take(max + 1).read_to_end(&mut data)?;
    ensure!(
        data.len() as u64 <= max && !data.contains(&0),
        "binary or oversized source"
    );
    if language(path) == Some("python")
        && data.split(|b| *b == b'\n').take(2).any(|line| {
            let s = String::from_utf8_lossy(line);
            let s = s.trim_start();
            s.starts_with('#')
                && s.split_once("coding").is_some_and(|(_, v)| {
                    let Some(v) = v.strip_prefix([':', '=']) else {
                        return false;
                    };
                    matches!(
                        v.trim_start()
                            .split(|c: char| !c.is_ascii_alphanumeric()
                                && !matches!(c, '_' | '-' | '.'))
                            .next()
                            .unwrap_or("")
                            .to_ascii_lowercase()
                            .as_str(),
                        "latin-1" | "latin1" | "iso-8859-1" | "iso8859-1"
                    )
                })
        })
    {
        return Ok(data.into_iter().map(char::from).collect());
    }
    String::from_utf8(data).with_context(|| format!("unsupported encoding: {}", path.display()))
}

pub fn budget() -> u64 {
    static BUDGET: OnceLock<u64> = OnceLock::new();
    *BUDGET.get_or_init(|| {
        std::env::var("CODEGRAPH_INDEX_INPUT_MIB")
            .ok()
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(512)
            .clamp(1, 4096)
            << 20
    })
}
