use anyhow::{Context, Result, ensure};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};
pub fn create(path: &Path, content: &str) -> Result<()> {
    let dir = path.parent().context("missing settings directory")?;
    fs::create_dir_all(dir)?;
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    file.write_all(content.as_bytes())?;
    if let Err(e) = file.persist_noclobber(path) {
        ensure!(
            e.error.kind() == std::io::ErrorKind::AlreadyExists
                && path.symlink_metadata()?.is_file(),
            "cannot initialize {}",
            path.display()
        );
    }
    Ok(())
}
pub use codegraph_project::{private, private_dir};
pub fn state(base: &Path) -> Result<PathBuf> {
    let dir = base.join(".codegraph");
    private_dir(&dir)?;
    if !dir.join(".gitignore").try_exists()? {
        create(&dir.join(".gitignore"), "*\n")?;
    }
    Ok(dir)
}
