//! Checked storage and atomic publication of disposable semantic records.
use anyhow::{Result, ensure};
use std::{
    fs,
    io::{Read, Write},
    os::unix::fs::OpenOptionsExt,
    path::Path,
};
pub const LIMIT: u64 = 48 * 1024 * 1024;
pub fn decode<T: serde::de::DeserializeOwned>(file: &Path) -> Result<T> {
    let f = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(file)?;
    ensure!(f.metadata()?.is_file(), "invalid semantic file");
    let mut bytes = Vec::new();
    f.take(LIMIT + 1).read_to_end(&mut bytes)?;
    ensure!(
        (8..=LIMIT as usize).contains(&bytes.len()),
        "invalid layer size"
    );
    let (check, data) = bytes.split_at(8);
    ensure!(
        xxhash_rust::xxh3::xxh3_64(data).to_le_bytes() == check,
        "invalid semantic checksum"
    );
    Ok(serde_json::from_slice(data)?)
}
pub fn publish(
    dir: &Path,
    file: &Path,
    bytes: &[u8],
    lock: bool,
    validate: impl FnOnce() -> Result<()>,
) -> Result<()> {
    ensure!(
        bytes.len() + 8 <= LIMIT as usize,
        "semantic layer too large"
    );
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    tmp.write_all(&xxhash_rust::xxh3::xxh3_64(bytes).to_le_bytes())?;
    tmp.write_all(bytes)?;
    // Serialization can be slow. Revalidate under the same short publication
    // lock as the syntax writer, without holding it during LSP work.
    let _guard = if lock {
        let dir = fs::File::open(dir)?;
        dir.lock()?;
        Some(dir)
    } else {
        None
    };
    validate()?;
    tmp.persist(file)?;
    Ok(())
}

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
