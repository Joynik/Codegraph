//! Keep the published generation and two recent rollback snapshots.
//! Never recursively delete a directory or follow a symlink.
use super::*;
pub(super) fn prune(current: &Path) {
    let Some(base) = current.parent() else { return };
    let Ok(entries) = fs::read_dir(base) else {
        return;
    };
    let mut old: Vec<_> = entries
        .flatten()
        .filter_map(|e| {
            let name = e.file_name();
            let suffix = name.to_str()?.strip_prefix("native-")?;
            if suffix.len() != 16
                || !suffix.bytes().all(|b| b.is_ascii_hexdigit())
                || !e.file_type().ok()?.is_dir()
                || e.path() == current
            {
                return None;
            }
            Some((
                e.path()
                    .join("sources")
                    .symlink_metadata()
                    .ok()?
                    .modified()
                    .ok()?,
                e.path(),
            ))
        })
        .collect();
    old.sort_unstable_by(|a, b| b.cmp(a));
    for (_, path) in old.into_iter().skip(2) {
        let _ = retire(&path);
    }
}

fn retire(dir: &Path) -> Result<()> {
    let open = |p: &Path| {
        fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(p)
    };
    let gate = open(dir)?;
    gate.try_lock()?;
    let meta = gate.metadata()?;
    // SAFETY: geteuid has no preconditions.
    ensure!(
        meta.is_dir() && meta.uid() == unsafe { libc::geteuid() } && meta.mode() & 0o077 == 0,
        "unsafe generation"
    );
    let file = open(&dir.join("sources"))?;
    file.try_lock()?;
    ensure!(file.metadata()?.is_file(), "invalid generation");
    for e in fs::read_dir(dir)? {
        let e = e?;
        ensure!(
            e.file_type()?.is_file()
                && matches!(
                    e.file_name().to_str(),
                    Some("sources" | "structure" | "changes")
                ),
            "unknown cache file"
        );
    }
    for name in ["changes", "structure", "sources"] {
        if let Err(e) = fs::remove_file(dir.join(name))
            && e.kind() != std::io::ErrorKind::NotFound
        {
            return Err(e.into());
        }
    }
    fs::remove_dir(dir)?;
    Ok(())
}
