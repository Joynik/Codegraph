use super::Config;
use anyhow::{Context, Result, ensure};
use std::{
    fs,
    io::Write,
    os::unix::fs::{DirBuilderExt, MetadataExt},
    path::{Path, PathBuf},
};

const DEFAULTS: &str = include_str!("../servers.toml");
pub(crate) fn global() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .filter(|h| !h.is_empty())
        .map(|h| PathBuf::from(h).join(".config/codegraph/servers.toml"))
}
fn create(path: &Path, content: &str) -> Result<()> {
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
pub fn initialize(base: &Path) -> Result<()> {
    let dir = base.join(".codegraph");
    if !dir.try_exists()? {
        fs::DirBuilder::new().mode(0o700).create(&dir)?;
    }
    codegraph::Index::cache_dir(base)?;
    create(&dir.join(".gitignore"), "*\n")?;
    create(
        &dir.join("servers.toml"),
        "# Override selected keys from ~/.config/codegraph/servers.toml here.\n# prefer_project_tsc = false\n",
    )?;
    if let Some(file) = global() {
        create(&file, DEFAULTS)?;
    }
    Ok(())
}
impl Config {
    pub(super) fn load(base: &Path, explicit: Option<&Path>) -> Result<Self> {
        let mut table = toml::from_str::<toml::Table>(DEFAULTS)?;
        let mut merge = |path: &Path, global_settings: bool| -> Result<()> {
            let text =
                fs::read_to_string(path).with_context(|| format!("read {}", path.display()))?;
            let mut entries = toml::from_str::<toml::Table>(&text)
                .with_context(|| format!("parse {}", path.display()))?;
            if let Some(value) = entries.remove("logging") {
                ensure!(global_settings, "logging is global only");
                let _: crate::logging::Settings = value.try_into()?;
            }
            ensure!(
                global_settings || explicit.is_some() || !entries.contains_key("trusted_projects"),
                "trusted_projects requires global settings or explicit --config"
            );
            table.extend(entries);
            Ok(())
        };
        if let Some(file) = explicit {
            merge(file, false)?;
        } else {
            if let Some(file) = global()
                && file.try_exists()?
            {
                merge(&file, true)?;
            }
            let dir = base.join(".codegraph");
            let file = dir.join("servers.toml");
            if file.try_exists()? {
                // A directory checked out from Git must not enable command overrides by default.
                for path in [&dir, &file] {
                    let meta = path.symlink_metadata()?;
                    // SAFETY: geteuid has no preconditions.
                    ensure!(
                        !meta.is_symlink()
                            && meta.uid() == unsafe { libc::geteuid() }
                            && meta.mode() & 0o077 == 0,
                        "settings must be private: {}",
                        path.display()
                    );
                }
                merge(&file, false)?;
            }
        }
        Ok(table.try_into()?)
    }
}
