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
    codegraph::global_settings()?.parent().map(Path::to_owned)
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
    let entries = parse_config(path, &text)?;
    validate(&entries, local)
        .with_context(|| format!("Configuration error in {}", path.display()))?;
    Ok(entries)
}
fn parse_config(path: &Path, text: &str) -> Result<toml::Table> {
    toml::from_str(text).map_err(|e: toml::de::Error| {
        let offset = e.span().map_or(0, |span| span.start);
        let line = 1 + text.bytes().take(offset).filter(|&b| b == b'\n').count();
        let key = text
            .lines()
            .nth(line - 1)
            .and_then(|row| row.split_once('='))
            .map(|(key, _)| key.trim());
        let hint = match (e.message().contains("duplicate key"), key) {
            (true, Some("enabled")) => concat!(
                "Duplicate key 'enabled'. Put each enabled setting once under ",
                "its own active [logging] or [journal] header."
            ),
            (true, _) => "Duplicate key or section. Keep only one definition per section.",
            _ => "Invalid TOML. Check the section header, quotes, brackets and key = value syntax.",
        };
        anyhow::anyhow!("Configuration error at {}:{line}. {hint}", path.display())
    })
}

fn validate(entries: &toml::Table, local: bool) -> Result<()> {
    for (key, value) in entries {
        let strings = || value.as_array().filter(|a| a.iter().all(|v| v.is_str()));
        match key.as_str() {
            "agent" | "prefer_project_tsc" => {
                ensure!(value.is_bool(), "{key} expects true or false")
            }
            "rust" | "python" | "swift" | "typescript" => ensure!(
                strings()
                    .and_then(|a| a.first())
                    .and_then(|v| v.as_str())
                    .is_some_and(|s| !s.trim().is_empty()),
                "{key} expects an array starting with an executable name"
            ),
            "trusted_projects" => {
                ensure!(
                    !local,
                    "trusted_projects requires global settings or explicit --config"
                );
                ensure!(
                    strings().is_some_and(|a| a
                        .iter()
                        .all(|v| v.as_str().is_some_and(|s| Path::new(s).is_absolute()))),
                    "trusted_projects expects absolute paths in an array"
                );
            }
            "enabled" => anyhow::bail!(
                "Put enabled under [logging] or [journal]. Leave the section header active."
            ),
            "session" | "logging" | "journal" | "index" | "exclude" => {
                ensure!(
                    local || key != "index",
                    "[{key}] belongs in .codegraph/config.toml"
                );
                for (field, v) in value
                    .as_table()
                    .with_context(|| format!("Use a [{key}] section"))?
                {
                    match (key.as_str(), field.as_str()) {
                        ("logging" | "journal", "enabled")
                        | ("journal", "include_responses")
                        | ("index", "respect_gitignore") => {
                            ensure!(v.is_bool(), "{key}.{field} expects true or false")
                        }
                        ("session", "hook_timeout_minutes") => ensure!(
                            v.as_integer().is_some_and(|n| n > 0 && n <= i64::MAX / 60),
                            "session.hook_timeout_minutes expects positive whole minutes"
                        ),
                        ("journal", "retention_days") => ensure!(
                            v.as_integer().is_some_and(|n| n > 0),
                            "journal.retention_days expects a positive integer"
                        ),
                        ("exclude", "paths") | ("index", "include") => ensure!(
                            v.as_array().is_some_and(|a| a.iter().all(|e| e.is_str())),
                            "{key}.{field} expects a list of strings"
                        ),
                        _ => anyhow::bail!(
                            "Unknown setting '{field}' in [{key}]. Check section headers and put server commands before all sections."
                        ),
                    }
                }
            }
            _ => anyhow::bail!(
                "Unknown configuration key or section '{key}'. Check spelling against the config.toml template."
            ),
        }
    }
    Ok(())
}

const LOCAL: &str = r#"
# Project only. Re-include selected files skipped by normal discovery.
[index]
# respect_gitignore = true
# include = ["/build/keep.rs"]

"#;

fn initialize_file(dir: &Path, local: bool) -> Result<()> {
    let path = dir.join("config.toml");
    if path.try_exists()? {
        let entries = read(&path, local)?;
        let meta = path.symlink_metadata()?;
        if !private(&meta) || meta.nlink() != 1 {
            return Ok(());
        }
        let old = fs::read_to_string(&path)?;
        // Upgrade only generated templates. Never discard hand-written files.
        if !old.contains("# Codegraph settings. Uncomment only the values you want to change.") {
            return Ok(());
        }
        let mut updated = old.clone();
        if !entries.contains_key("session") {
            updated.push_str("\n[session]\n# hook_timeout_minutes = 30\n");
        }
        if !local && !entries.contains_key("exclude") {
            updated.push_str("\n[exclude]\n# paths = [\"legacy/\", \"*.generated.ts\"]\n");
        }
        for section in ["logging", "journal", "index", "exclude"] {
            updated = updated.replace(&format!("\n# [{section}]\n"), &format!("\n[{section}]\n"));
        }
        if updated == old {
            return Ok(());
        }
        let Ok(mut after) = toml::from_str::<toml::Table>(&updated) else {
            return Ok(());
        };
        after.retain(|key, v| {
            entries.contains_key(key) || !v.as_table().is_some_and(toml::Table::is_empty)
        });
        if after != entries {
            return Ok(());
        }
        let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
        tmp.write_all(updated.as_bytes())?;
        ensure!(
            fs::read(&path)? == old.as_bytes(),
            "settings changed during initialization"
        );
        tmp.persist(path)?;
        return Ok(());
    }
    if !local {
        return create(&path, TEMPLATE);
    }
    let inherited = TEMPLATE.replacen("agent = true", "# agent = true", 1);
    create(
        &path,
        &format!(
            "# Local settings override global keys. Exclusions add to global rules.\n{inherited}{LOCAL}"
        ),
    )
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
    pub hook_timeout_minutes: Option<u64>,
    pub logging: bool,
    pub journal: bool,
    pub retention_days: Option<std::num::NonZeroU64>,
    pub include_responses: bool,
}
fn load(base: &Path, explicit: Option<&Path>) -> Result<(toml::Table, Options)> {
    let mut options = Options::default();
    let mut table = toml::Table::new();
    let mut paths = Vec::new();
    let mut merge = |file: &Path, local: bool| -> Result<()> {
        let mut entries = read(file, local)?;
        ensure!(
            !local || !entries.contains_key("trusted_projects"),
            "trusted_projects requires global settings or explicit --config"
        );
        if let Some(v) = entries.remove("session")
            && let Some(n) = v
                .get("hook_timeout_minutes")
                .and_then(toml::Value::as_integer)
        {
            options.hook_timeout_minutes = Some(n as u64);
        }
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
        entries.remove("index");
        if let Some(exclude) = entries.remove("exclude")
            && let Some(list) = exclude.get("paths")
        {
            ensure!(
                local || codegraph::global_settings().as_deref() == Some(file),
                "put exclude paths in global or project config.toml"
            );
            paths.extend(list.clone().try_into::<Vec<String>>()?);
        }
        table.extend(entries);
        Ok(())
    };
    if let Some(file) = explicit {
        merge(file, false)?;
    } else {
        for (dir, local) in [(global_dir(), false), (Some(base.join(".codegraph")), true)] {
            let Some(dir) = dir else { continue };
            let file = dir.join("config.toml");
            if file.try_exists()? {
                merge(&file, local)?;
            }
        }
    }
    if !paths.is_empty() {
        codegraph::Exclusions::from_paths(base, paths)?;
    }
    Ok((table, options))
}
// Safe queries never inherit execution options. Only a session opt-in permits
// reading the private project journal policy, and invalid settings disable capture.
pub fn safe_journal_days(base: &Path) -> Option<u64> {
    if std::env::var_os("CODEGRAPH_JOURNAL_SAFE")?.as_os_str() != "1" {
        return None;
    }
    let mut local = read(&base.join(".codegraph/config.toml"), true).ok()?;
    let policy: Journal = local.remove("journal")?.try_into().ok()?;
    if policy.enabled != Some(true) {
        return None;
    }
    if let Some(days) = policy.retention_days {
        return Some(days.get());
    }
    if let Some(path) = codegraph::global_settings()
        && path.try_exists().ok()?
        && let Some(table) = read(&path, false).ok()?.remove("journal")
    {
        let defaults: Journal = table.try_into().ok()?;
        return Some(defaults.retention_days.map_or(7, |days| days.get()));
    }
    Some(7)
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
