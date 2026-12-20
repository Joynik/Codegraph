mod template;
use super::Config;
use anyhow::{Context, Result, ensure};
use std::{
    fs,
    io::{Read, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
};

const TEMPLATE: &str = include_str!("../../../config.toml");
const DEFAULTS: &str = r#"
rust = ["rust-analyzer"]
python = ["ty","server"]
prefer_project_tsc = true
"#;

fn global_dir() -> Option<PathBuf> {
    codegraph::global_settings()?.parent().map(Path::to_owned)
}
pub(crate) fn create(path: &Path, content: &str) -> Result<()> {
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
fn read(path: &Path, local: bool, update: bool) -> Result<toml::Table> {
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
    let open = || -> std::io::Result<_> {
        let file = fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW)
            .open(path)?;
        let metadata = file.metadata()?;
        Ok((file, metadata))
    };
    let (mut file, mut m) = open()?;
    // Another client can atomically replace the template between open and fstat.
    // Reopen the published file and apply all ownership and link checks to it.
    if local && m.nlink() == 0 {
        (file, m) = open()?;
    }
    ensure!(
        m.is_file() && (!local || (private(&m) && m.nlink() == 1)),
        "settings must be private: {}",
        path.display()
    );
    let mut text = String::new();
    (&file).take(1048577).read_to_string(&mut text)?;
    ensure!(text.len() <= 1048576, "settings too large");
    let mut entries = parse_config(path, &text)?;
    let version = match entries.remove("config_version") {
        Some(v) => v
            .as_integer()
            .filter(|v| *v >= 0)
            .context("config_version expects a nonnegative integer")?,
        None => 0,
    };
    ensure!(
        version <= template::VERSION,
        "{} requires a newer Codegraph (config_version {version})",
        path.display()
    );
    normalize(&mut entries)
        .with_context(|| format!("Configuration error in {}", path.display()))?;
    validate(&entries, local)
        .with_context(|| format!("Configuration error in {}", path.display()))?;
    if update
        && version < template::VERSION
        && let Err(e) = template::refresh(path, local, &file, &text, &entries)
    {
        crate::logging::error("config_update", &e);
        // Read-only clients can still use a valid previous configuration.
        if !e.downcast_ref::<std::io::Error>().is_some_and(|e| {
            matches!(
                e.kind(),
                std::io::ErrorKind::PermissionDenied | std::io::ErrorKind::ReadOnlyFilesystem
            )
        }) {
            return Err(e).with_context(|| format!("Cannot update {}", path.display()));
        }
    }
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

// Translate both file layouts to the same runtime keys before applying precedence.
fn normalize(entries: &mut toml::Table) -> Result<()> {
    use toml::Value;
    if let Some(v) = entries.remove("global") {
        let global = v.as_table().context("Use a [global] section")?;
        for (key, value) in global {
            ensure!(key == "agent", "Unknown setting '{key}' in [global]");
            ensure!(
                entries.insert(key.clone(), value.clone()).is_none(),
                "Duplicate global.{key}"
            );
        }
    }
    // Normalize old analysis tables and new language sections before layering files.
    let mut analysis = match entries.remove("analysis") {
        Some(Value::Table(t)) => t,
        Some(_) => anyhow::bail!("Use a language section for analysis settings"),
        None => toml::Table::new(),
    };
    ensure!(
        !analysis.values().any(|v| v.get("lsp_enabled").is_some()),
        "Set enabled in the language's -lsp section"
    );
    let mut idle = match entries.remove("idle_timeout") {
        Some(Value::Table(t)) => t,
        Some(_) => anyhow::bail!("Use idle_timeout in a language section"),
        None => toml::Table::new(),
    };
    for section in [
        "rust",
        "swift",
        "python",
        "typescript",
        "javascript",
        "html",
        "css",
        "dart",
    ] {
        let lang = if section == "javascript" {
            "typescript"
        } else {
            section
        };
        let lsp = format!("{section}-lsp");
        let mut server = match entries.remove(&lsp) {
            Some(Value::Table(t)) => t,
            Some(_) => anyhow::bail!("Use a [{lsp}] section"),
            None => toml::Table::new(),
        };
        if let Some(enabled) = server.remove("enabled") {
            let settings = analysis
                .entry(lang)
                .or_insert_with(|| Value::Table(toml::Table::new()))
                .as_table_mut()
                .context("Expected language settings")?;
            ensure!(
                settings.insert("lsp_enabled".into(), enabled).is_none(),
                "Duplicate {lsp}.enabled"
            );
        }
        if server
            .keys()
            .any(|k| matches!(k.as_str(), "mode" | "dynamic_fallback" | "syntax" | "lsp"))
        {
            anyhow::bail!("Put analyzer settings in [{section}]");
        }
        let fields = match entries.remove(section) {
            Some(Value::Table(t)) => t,
            Some(v) if v.is_array() && section != "javascript" => {
                toml::Table::from_iter([("command".into(), v)])
            }
            Some(_) => anyhow::bail!("Use a [{section}] section"),
            None => toml::Table::new(),
        };
        for (key, v) in fields {
            ensure!(
                server.insert(key.clone(), v).is_none(),
                "Duplicate setting {key} for {section}"
            );
        }
        for key in ["mode", "dynamic_fallback", "syntax", "servers", "lsp"] {
            if let Some(value) = server.remove(key) {
                let settings = analysis
                    .entry(lang)
                    .or_insert_with(|| Value::Table(toml::Table::new()))
                    .as_table_mut()
                    .context("Expected language settings")?;
                ensure!(
                    settings.insert(key.into(), value).is_none(),
                    "Duplicate {section}.{key}"
                );
            }
        }
        let mut fields = server;
        if let Some(timeout) = fields.remove("idle_timeout") {
            ensure!(
                idle.get(lang).is_none_or(|v| v == &timeout),
                "Conflicting idle_timeout for {lang} in [{section}]"
            );
            idle.insert(lang.into(), timeout);
        }
        if lang == "swift" {
            if !fields.is_empty() {
                entries.insert(lang.into(), Value::Table(fields));
            }
            continue;
        }
        for (key, v) in fields {
            let target = match key.as_str() {
                "command" => lang,
                "prefer_project_tsc" | "trusted_projects" if lang == "typescript" => &key,
                _ => anyhow::bail!("Unknown setting '{key}' in [{section}]"),
            };
            ensure!(
                entries.get(target).is_none_or(|old| old == &v),
                "Conflicting {lang}.{key} in [{section}]"
            );
            entries.insert(target.into(), v);
        }
    }
    for (_, v) in &mut analysis {
        if let Some(fields) = v.as_table_mut()
            && let Some(mode) = fields.remove("lsp")
        {
            ensure!(
                fields.insert("mode".into(), mode).is_none(),
                "Duplicate analysis mode"
            );
        }
    }
    if !analysis.is_empty() {
        entries.insert("analysis".into(), Value::Table(analysis));
    }
    if !idle.is_empty() {
        entries.insert("idle_timeout".into(), Value::Table(idle));
    }
    Ok(())
}

fn validate(entries: &toml::Table, local: bool) -> Result<()> {
    for (key, value) in entries {
        let strings = || value.as_array().filter(|a| a.iter().all(|v| v.is_str()));
        match key.as_str() {
            "analysis" => {
                crate::analysis::parse(value.clone())?;
            }
            "agent" | "prefer_project_tsc" => {
                ensure!(value.is_bool(), "{key} expects true or false")
            }
            "swift" if value.is_table() => crate::swift::validate(value)?,
            "rust" | "python" | "swift" | "html" | "css" | "dart" | "typescript" => ensure!(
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
            "idle_timeout" | "session" | "logging" | "journal" | "index" | "exclude" => {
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
                        (
                            "idle_timeout",
                            "rust" | "typescript" | "python" | "swift" | "html" | "css" | "dart",
                        ) => ensure!(
                            v.as_integer().is_some_and(|n| n > 0),
                            "idle_timeout.{field} expects positive whole seconds"
                        ),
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
                            "Unknown setting '{field}' in [{key}]. Check section headers and put command in its language section."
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
[index]
# Skip files excluded by Git during project discovery.
# respect_gitignore = true

# Re-include selected files skipped by normal discovery.
# include = ["/build/keep.rs"]

"#;

fn initialize_file(dir: &Path, local: bool) -> Result<()> {
    let path = dir.join("config.toml");
    if path.try_exists()? {
        read(&path, local, true)?;
        Ok(())
    } else {
        create(&path, &template::fresh(local))
    }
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
    pub unavailable: Vec<String>,
    pub configured: crate::analysis::Policies,
    pub lsp_enabled: std::collections::BTreeMap<String, bool>,
    pub policies: crate::analysis::Policies,
    pub dynamic_fallback: std::collections::BTreeMap<String, bool>,
    pub rust_servers: Option<Vec<crate::lsp::adapter::Adapter>>,
    pub agent: bool,
    pub idle_timeout: std::collections::BTreeMap<String, u64>,
    pub hook_timeout_minutes: Option<u64>,
    pub logging: bool,
    pub journal: bool,
    pub retention_days: Option<std::num::NonZeroU64>,
    pub include_responses: bool,
}
fn load(base: &Path, explicit: Option<&Path>, update: bool) -> Result<(toml::Table, Options)> {
    let mut options = Options::default();
    for lang in crate::analysis::LANGUAGES {
        options
            .policies
            .insert(lang.into(), crate::analysis::Policy::Syntax);
        options.dynamic_fallback.insert(lang.into(), false);
    }
    let mut table = toml::Table::new();
    let mut paths = Vec::new();
    let mut swift = toml::Table::new();
    let mut merge = |file: &Path, local: bool| -> Result<()> {
        let mut entries = read(file, local, update && explicit.is_none())?;
        ensure!(
            !local || !entries.contains_key("trusted_projects"),
            "trusted_projects requires global settings or explicit --config"
        );
        if let Some(v) = entries.remove("analysis") {
            for (lang, cfg) in crate::analysis::parse(v)? {
                if !crate::analysis::LANGUAGES.contains(&lang.as_str()) {
                    continue;
                }
                if let Some(enabled) = cfg.lsp_enabled {
                    options.lsp_enabled.insert(lang.clone(), enabled);
                }
                if let Some(enabled) = cfg.dynamic_fallback {
                    options.dynamic_fallback.insert(lang.clone(), enabled);
                }
                if let Some(mode) = cfg.mode {
                    options.policies.insert(lang, mode);
                }
                if cfg.servers.is_some() {
                    options.rust_servers = cfg.servers;
                }
            }
        }
        if let Some(v) = entries.remove("swift") {
            match v {
                toml::Value::Table(fields) => swift.extend(fields),
                legacy => {
                    swift.insert("command".into(), legacy);
                }
            }
        }
        if let Some(v) = entries.remove("idle_timeout") {
            options
                .idle_timeout
                .extend(v.try_into::<std::collections::BTreeMap<String, u64>>()?);
        }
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
    table.insert("swift".into(), toml::Value::Table(swift));
    // Evaluate the opt-in only after both files have been merged. Built-in
    // command examples must never count as an explicitly selected server.
    options.configured = options.policies.clone();
    for (lang, mode) in &mut options.policies {
        if *mode == crate::analysis::Policy::Syntax {
            continue;
        }
        let command = if lang == "swift" {
            table["swift"].get("command")
        } else {
            table.get(lang)
        };
        let executable = command.and_then(|v| v.as_array()?.first()?.as_str());
        if options.lsp_enabled.get(lang) != Some(&true) || executable.is_none() {
            *mode = crate::analysis::Policy::Syntax;
            continue;
        }
        let standard_tsc = lang == "typescript" && is_standard_tsc(command);
        let found = if standard_tsc {
            crate::typescript::system_path(base).is_some()
                || (table
                    .get("prefer_project_tsc")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(true)
                    && table
                        .get("trusted_projects")
                        .and_then(|v| v.as_array())
                        .is_some_and(|paths| {
                            paths
                                .iter()
                                .filter_map(|v| v.as_str())
                                .any(|s| Path::new(s).canonicalize().is_ok_and(|p| p == base))
                        })
                    && crate::typescript::project(base).is_some())
        } else {
            executable.is_some_and(|exe| crate::workspace::executable(base, exe).is_some())
        };
        let missing_script = codegraph::graph::resources::supports(lang)
            && executable
                .and_then(|exe| Path::new(exe).file_name())
                .is_some_and(|n| n == "node")
            && command
                .and_then(|v| v.as_array()?.get(1)?.as_str())
                .is_some_and(|arg| arg.ends_with(".js") && !base.join(arg).is_file());
        if !found || missing_script {
            options.unavailable.push(lang.clone());
            *mode = crate::analysis::Policy::Syntax;
        }
    }
    Ok((table, options))
}
// Safe queries never inherit execution options. Only a session opt-in permits
// reading the private project journal policy, and invalid settings disable capture.
pub fn safe_journal_days(base: &Path) -> Option<u64> {
    if std::env::var_os("CODEGRAPH_JOURNAL_SAFE")?.as_os_str() != "1" {
        return None;
    }
    let mut local = read(&base.join(".codegraph/config.toml"), true, false).ok()?;
    let policy: Journal = local.remove("journal")?.try_into().ok()?;
    if policy.enabled != Some(true) {
        return None;
    }
    if let Some(days) = policy.retention_days {
        return Some(days.get());
    }
    if let Some(path) = codegraph::global_settings()
        && path.try_exists().ok()?
        && let Some(table) = read(&path, false, false).ok()?.remove("journal")
    {
        let defaults: Journal = table.try_into().ok()?;
        return Some(defaults.retention_days.map_or(7, |days| days.get()));
    }
    Some(7)
}

pub fn startup_options(base: &Path, explicit: Option<&Path>) -> Result<Options> {
    Ok(load(base, explicit, true)?.1)
}
pub fn options(base: &Path, explicit: Option<&Path>) -> Result<Options> {
    Ok(load(base, explicit, false)?.1)
}
fn is_standard_tsc(command: Option<&toml::Value>) -> bool {
    command.and_then(|v| v.as_array()).is_some_and(|args| {
        args.iter()
            .map(|v| v.as_str())
            .eq(["tsc", "--lsp", "--stdio"].map(Some))
    })
}
impl Config {
    pub(super) fn load(base: &Path, explicit: Option<&Path>) -> Result<Self> {
        let mut table = toml::from_str::<toml::Table>(DEFAULTS)?;
        table.extend(load(base, explicit, false)?.0);
        // Preserve version and project trust checks for the standard tsc invocation.
        if is_standard_tsc(table.get("typescript")) {
            table.remove("typescript");
        }
        let mut generic_servers = std::collections::BTreeMap::new();
        for lang in crate::analysis::GENERIC_SERVERS {
            if let Some(command) = table.remove(lang) {
                generic_servers.insert(lang.to_owned(), command.try_into()?);
            }
        }
        let mut config: Self = table.try_into()?;
        config.generic_servers = generic_servers;
        Ok(config)
    }
}
