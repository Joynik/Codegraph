use super::Config;
use anyhow::{Context, Result, ensure};
use std::{
    fs,
    io::{Read, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
};

const TEMPLATE: &str = include_str!("../config.toml");
const DEFAULTS: &str = r#"
rust = ["rust-analyzer"]
python = ["ty","server"]
swift = ["sourcekit-lsp"]
prefer_project_tsc = true
"#;

fn global_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .filter(|h| !h.is_empty())
        .map(|h| PathBuf::from(h).join(".config/codegraph"))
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
pub fn private_dir(path: &Path) -> Result<()> {
    match fs::DirBuilder::new().mode(0o700).create(path) {
        Err(e) if e.kind() != std::io::ErrorKind::AlreadyExists => return Err(e.into()),
        _ => {}
    }
    let m = path.symlink_metadata()?;
    ensure!(
        m.is_dir() && private(&m),
        "directory must be private: {}",
        path.display()
    );
    Ok(())
}
fn private(m: &fs::Metadata) -> bool {
    // SAFETY: geteuid has no preconditions.
    m.uid() == unsafe { libc::geteuid() } && m.mode() & 0o077 == 0
}
pub fn state(base: &Path) -> Result<PathBuf> {
    let dir = base.join(".codegraph");
    private_dir(&dir)?;
    if !dir.join(".gitignore").try_exists()? {
        create(&dir.join(".gitignore"), "*\n")?;
    }
    Ok(dir)
}
fn read(path: &Path, local: bool) -> Result<toml::Table> {
    if local {
        let m = path
            .parent()
            .context("missing directory")?
            .symlink_metadata()?;
        ensure!(
            m.is_dir() && private(&m),
            "settings must be private: {}",
            path.display()
        );
    }
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW)
        .open(path)?;
    let m = file.metadata()?;
    ensure!(
        m.is_file() && (!local || (private(&m) && m.nlink() == 1)),
        "settings must be private: {}",
        path.display()
    );
    let mut text = String::new();
    file.take(1048577).read_to_string(&mut text)?;
    ensure!(text.len() <= 1048576, "settings too large");
    let mut entries = toml::from_str::<toml::Table>(&text)
        .with_context(|| format!("parse {}", path.display()))?;
    if path.ends_with("servers.toml")
        && let Some(log) = entries.get_mut("logging").and_then(|v| v.as_table_mut())
    {
        log.remove("directory");
    }
    Ok(entries)
}
fn initialize_file(dir: &Path, local: bool) -> Result<()> {
    let new = dir.join("config.toml");
    if new.try_exists()? {
        read(&new, local)?;
        return Ok(());
    }
    let mut template = String::new();
    if local {
        template.push_str(
            "# Local values override ~/.config/codegraph/config.toml one key at a time.\n",
        );
    }
    template.push_str(TEMPLATE);
    if local {
        template.push_str(
            r#"
# Project only. Re-include selected files skipped by normal discovery.
# [index]
# respect_gitignore = true
# include = ["/build/keep.rs"]
#
# Project only. Uncomment [exclude] and paths. These rules win over include.
# Use / separators and gitignore patterns.
# /legacy/ skips the root folder and everything inside it.
# /src/old.rs skips one file. generated/ skips folders at any depth.
# *.generated.ts matches file names at any depth. Use [] to clear the list.
# [exclude]
# paths = ["/legacy/", "/src/old.rs", "generated/", "*.generated.ts"]
"#,
        );
    }
    let legacy = dir.join("servers.toml");
    if legacy.try_exists()? {
        template.push_str("\n# Migrated from servers.toml. The original file is unchanged.\n");
        template.push_str(&toml::to_string(&read(&legacy, local)?)?);
    }
    create(&new, &template)
}
pub fn initialize(base: &Path) -> Result<()> {
    let dir = state(base)?;
    codegraph::Index::cache_dir(base)?;
    initialize_file(&dir, true)?;
    if let Some(dir) = global_dir() {
        initialize_file(&dir, false)?;
    }
    Ok(())
}

#[derive(Default, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Switch {
    enabled: Option<bool>,
}
#[derive(Default, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Journal {
    enabled: Option<bool>,
    include_responses: Option<bool>,
    retention_days: Option<std::num::NonZeroU64>,
}
#[derive(Default)]
pub struct Options {
    pub agent: bool,
    pub logging: bool,
    pub journal: bool,
    pub retention_days: Option<std::num::NonZeroU64>,
    pub include_responses: bool,
}
fn load(base: &Path, explicit: Option<&Path>) -> Result<(toml::Table, Options)> {
    let mut options = Options::default();
    let mut table = toml::Table::new();
    let mut merge = |file: &Path, local: bool| -> Result<()> {
        let mut entries = read(file, local)?;
        ensure!(
            !local || !entries.contains_key("trusted_projects"),
            "trusted_projects requires global settings or explicit --config"
        );
        if let Some(v) = entries.remove("agent") {
            options.agent = v.try_into()?;
        }
        if let Some(v) = entries.remove("logging") {
            let cfg: Switch = v.try_into().context("invalid logging settings")?;
            options.logging = cfg.enabled.unwrap_or(options.logging);
        }
        if let Some(v) = entries.remove("journal") {
            let cfg: Journal = v.try_into().context("invalid journal settings")?;
            options.retention_days = cfg.retention_days.or(options.retention_days);
            options.journal = cfg.enabled.unwrap_or(options.journal);
            options.include_responses = cfg.include_responses.unwrap_or(options.include_responses);
        }
        let exclude = entries.remove("exclude");
        if entries.remove("index").is_some() || exclude.is_some() {
            ensure!(local, "index and exclude belong in .codegraph/config.toml");
            codegraph::Exclusions::load(base)?;
        }
        table.extend(entries);
        Ok(())
    };
    if let Some(file) = explicit {
        merge(file, false)?;
    } else {
        for (dir, local) in [(global_dir(), false), (Some(base.join(".codegraph")), true)] {
            let Some(dir) = dir else { continue };
            for name in ["config.toml", "servers.toml"] {
                let file = dir.join(name);
                if file.try_exists()? {
                    merge(&file, local)?;
                    break;
                }
            }
        }
    }
    Ok((table, options))
}
pub fn options(base: &Path, explicit: Option<&Path>) -> Result<Options> {
    Ok(load(base, explicit)?.1)
}
impl Config {
    pub(super) fn load(base: &Path, explicit: Option<&Path>) -> Result<Self> {
        let mut table = toml::from_str::<toml::Table>(DEFAULTS)?;
        table.extend(load(base, explicit)?.0);
        Ok(table.try_into()?)
    }
}
