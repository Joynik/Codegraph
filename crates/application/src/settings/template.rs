//! Migrate generated examples only when the on-disk schema is older.
//! Preserve active values and verify its meaning before publishing.
use super::*;
use std::collections::BTreeMap;

pub(super) const VERSION: i64 = 13;

pub(super) fn fresh(local: bool) -> String {
    if !local {
        return TEMPLATE.to_owned();
    }
    let inherited = TEMPLATE
        .replacen("agent = true", "# agent = true", 1)
        .replace("\nmode = ", "\n# mode = ")
        .replace("\ndynamic_fallback = ", "\n# dynamic_fallback = ");
    format!("{inherited}{LOCAL}")
}

fn section(line: &str) -> Option<&str> {
    let name = line.trim().strip_prefix('[')?.split_once(']')?.0;
    Some(name.trim().trim_matches(['\'', '"']))
}

fn example(line: &str) -> Option<&str> {
    let key = line.strip_prefix("# ")?.split_once('=')?.0.trim();
    key.chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.'))
        .then_some(key)
}

fn generated(line: &str) -> bool {
    let Some(comment) = line.trim().strip_prefix('#') else {
        return false;
    };
    let body = comment.trim();
    body.is_empty()
        || section(body).is_some()
        || example(line.trim()).is_some()
        || TEMPLATE
            .lines()
            .chain(LOCAL.lines())
            .any(|v| v.trim() == line.trim())
        || matches!(
            line.trim(),
            "# indexed and dynamic use rust-analyzer. Uncomment enabled and command in [rust-lsp]."
                | "# native  - Build a saved graph with the language worker, without LSP (Rust only)."
                | "# native  - Build a saved graph with the language worker, without LSP (Rust and Python)."
                | "# both enabled and command in [dart-lsp]. If LSP is disabled, the command"
                | "# both enabled and command in [python-lsp]. If LSP is disabled, the command"
                | "# Use --rust-native with a Native worker to analyze Rust without an LSP server."
                | "# Native is selected on the command line, not through mode."
                | "# If LSP is disabled, unconfigured or unavailable, indexed and dynamic use syntax."
                | "# Override automatic server discovery for TypeScript and JavaScript."
                | "# Choose syntax, indexed or dynamic."
                | "# both enabled and command in [rust-lsp]. If LSP is disabled, the command"
                | "# Analysis defaults for each language. Use indexed or dynamic to enable LSP."
                | "# Project only. Re-include selected files skipped by normal discovery."
                | "# Codegraph settings. Uncomment only the values you want to change."
                | "# Keep top-level keys above all [sections]. Leave section headers active."
                | "# Compact impact, callers and callees with source evidence. Set false to disable."
                | "# Server commands are arrays. The first item is the executable."
                | "# Global or explicit config only. Trust exact roots before running project tools."
                | "# Language server inactivity in seconds. Override individual languages as needed."
                | "# Swift server and compiler modules for generated packages."
                | "# \"shared\" uses a private user cache. \"project\" keeps modules in .codegraph/swift/."
                | "# Optional shared directory. Use an absolute path or ~/ and a dedicated private folder."
                | "# Default on macOS: ~/Library/Caches/codegraph/swift-modules"
                | "# Use detailed Clang modules for both package preparation and indexing."
                | "# Errors only, under .codegraph/logs/ in each project. No source or arguments."
                | "# Query history under .codegraph/journal/ for seven UTC days by default."
                | "# Responses can contain source and secrets. Keep them off unless needed."
                | "# Positive number of UTC days, including today."
                | "# Detached hook inactivity in minutes. Queries renew this lease."
                | "# Built-in directory exclusions include node_modules/, target/, .venv/, venv/,"
                | "# __pycache__/, .*_cache/ and virtual environments containing pyvenv.cfg."
                | "# Project paths add to global paths. [] clears only this file's additions."
        )
        || body.starts_with("Local values override ")
        || body.starts_with("Local settings override ")
        || body.starts_with("Off by default. Uncomment for compact ")
        || body.starts_with("Keep top-level keys above ")
        || body.starts_with("Query history under .codegraph/")
}

// Only the bundled template determines ordering. Parse complete assignments,
// including multiline values, and copy their original text instead of encoding TOML.
#[derive(Default)]
struct Overrides {
    headers: BTreeMap<String, String>,
    fields: BTreeMap<(String, String), String>,
    notes: String,
}
// Route legacy keys before formatting so comments and values stay untouched.
fn destination<'a>(group: &str, key: &'a str) -> (String, &'a str) {
    let group = match group {
        "typescript" => "javascript",
        "typescript-lsp" => "javascript-lsp",
        other => other,
    };
    if matches!(
        group,
        "rust" | "swift" | "html" | "css" | "dart" | "python" | "javascript"
    ) {
        match key {
            "lsp" => return (group.into(), "mode"),
            "mode" | "dynamic_fallback" | "syntax" => {}
            _ => return (format!("{group}-lsp"), key),
        }
    }
    (group.into(), key)
}
impl Overrides {
    fn parse(text: &str) -> Result<Self> {
        let mut result = Self::default();
        let mut current = "";
        let mut lines = text.lines();
        let mut notes = String::new();
        while let Some(line) = lines.next() {
            if line.trim().is_empty() || generated(line) {
                continue;
            }
            if line.trim_start().starts_with('#') {
                notes.push_str(line);
                notes.push('\n');
                continue;
            }
            if let Some(name) = section(line) {
                current = name;
                if matches!(name, "idle_timeout" | "typescript" | "analysis")
                    || name.starts_with("analysis.")
                {
                    if let Some((_, comment)) = line.split_once('#') {
                        notes.push_str(&format!("#{comment}\n"));
                    }
                    continue;
                }
                result.headers.insert(name.into(), format!("{notes}{line}"));
                notes.clear();
                continue;
            }
            let (key, _) = line.split_once('=').context("missing assignment")?;
            let key = key.trim().trim_matches(['\'', '"']);
            let mut raw = line.to_owned();
            if raw.parse::<toml::Table>().is_err() {
                // All supported multiline settings are arrays or inline tables.
                // Avoid reparsing each element of a large list.
                loop {
                    let next = lines.next().context("incomplete setting")?;
                    raw.push('\n');
                    raw.push_str(next);
                    if next.contains([']', '}']) && raw.parse::<toml::Table>().is_ok() {
                        break;
                    }
                }
            }
            if current.is_empty() && key == "config_version" {
                continue;
            }
            let (group, field) = if current.is_empty() {
                key.rsplit_once('.')
                    .map_or((current, key), |(a, b)| (a.trim(), b.trim()))
            } else if current == "analysis" && key.contains('.') {
                key.split_once('.').context("missing language")?
            } else {
                (current, key)
            };
            let group = group.strip_prefix("analysis.").unwrap_or(group);
            if (current.is_empty() && (key == "analysis" || group == "analysis"))
                || (current == "analysis" && !key.contains('.'))
            {
                // Inline analysis maps are already validated. Expand their leaf settings.
                let parsed = raw.parse::<toml::Table>()?;
                let languages = if current == "analysis" {
                    &parsed
                } else {
                    parsed["analysis"]
                        .as_table()
                        .context("expected analysis table")?
                };
                for (lang, settings) in languages {
                    for (k, v) in settings.as_table().context("expected language table")? {
                        let (group, key) = destination(lang, k);
                        result
                            .fields
                            .insert((group, key.into()), format!("{notes}{key} = {v}\n"));
                        notes.clear();
                    }
                }
                if let Some((_, comment)) =
                    raw.rsplit_once('}').and_then(|(_, s)| s.split_once('#'))
                {
                    notes.push_str(&format!("#{comment}\n"));
                }
                continue;
            }
            let (group, field) = match (group, field) {
                ("", "agent") => ("global", "agent"),
                ("", "prefer_project_tsc" | "trusted_projects") => ("javascript", field),
                ("", "rust" | "python" | "swift" | "html" | "css" | "dart" | "typescript")
                    if !raw.split_once('=').unwrap().1.trim_start().starts_with('{') =>
                {
                    (field, "command")
                }
                (section, key) if section.ends_with("-lsp") => (section, key),
                ("idle_timeout", lang) => (lang, "idle_timeout"),
                ("", name)
                    if name.ends_with("-lsp")
                        || name.ends_with("-native")
                        || name.ends_with("-dynamic")
                        || matches!(name, "idle_timeout" | "global" | "javascript")
                        || codegraph_languages::KNOWN.contains(&name) =>
                {
                    let parsed = raw.parse::<toml::Table>()?;
                    let fields = parsed[field]
                        .as_table()
                        .context("expected settings table")?;
                    for (name, value) in fields {
                        let (section, setting) = if field == "idle_timeout" {
                            (name.as_str(), "idle_timeout")
                        } else {
                            (field, name.as_str())
                        };
                        let (section, setting) = destination(section, setting);
                        result.fields.insert(
                            (section, setting.into()),
                            format!("{notes}{setting} = {value}\n"),
                        );
                        notes.clear();
                    }
                    if let Some((_, comment)) =
                        raw.rsplit_once('}').and_then(|(_, s)| s.split_once('#'))
                    {
                        notes.push_str(&format!("#{comment}\n"));
                    }
                    continue;
                }
                ("", _) => (current, key),
                (
                    "global" | "swift" | "rust" | "html" | "css" | "dart" | "python" | "javascript"
                    | "typescript",
                    _,
                ) => (group, field),
                _ => (current, key),
            };
            let (group, field) = destination(group, field);
            if field != key {
                let end = raw.find('=').context("missing assignment")?;
                raw.replace_range(..raw[..end].trim_end().len(), field);
            }
            result
                .fields
                .insert((group, field.into()), format!("{notes}{raw}\n"));
            notes.clear();
        }
        result.notes = notes;
        Ok(result)
    }

    fn emit(&mut self, out: &mut String, section: &str, key: &str, line: &str) {
        if let Some(raw) = self.fields.remove(&(section.into(), key.into())) {
            out.push_str(&raw);
        } else {
            out.push_str(line);
            out.push('\n');
        }
    }
}

fn merge(text: &str, local: bool, before: &toml::Table) -> Result<String> {
    let mut saved = Overrides::parse(text)?;
    let template = fresh(local);
    let mut out = String::new();
    let mut current = "";
    let mut skip = false;
    for line in template.lines() {
        if let Some(name) = section(line) {
            if current.is_empty() {
                // Dotted and inline assignments belong above every table header.
                let extra: Vec<_> = saved
                    .fields
                    .keys()
                    .filter(|(group, _)| group.is_empty())
                    .cloned()
                    .collect();
                for key in extra {
                    out.push_str(&saved.fields.remove(&key).unwrap());
                }
            }
            current = name;
            skip = matches!(
                name,
                "logging" | "journal" | "session" | "index" | "exclude"
            ) && before.contains_key(name)
                && !saved.headers.contains_key(name);
            if !skip {
                out.push_str(saved.headers.get(name).map_or(line, String::as_str));
                out.push('\n');
            }
        } else if skip {
            continue;
        } else if line.starts_with("mode = ") || line.starts_with("dynamic_fallback = ") {
            saved.emit(&mut out, current, line.split_once(' ').unwrap().0, line);
        } else if line == "agent = true" {
            saved.emit(&mut out, current, "agent", "# agent = true");
        } else if let Some(key) = example(line) {
            saved.emit(&mut out, current, key, line);
        } else {
            out.push_str(line);
            out.push('\n');
        }
    }
    out.push_str(&saved.notes);
    if text.contains("\r\n") {
        out = out.replace('\n', "\r\n");
    }
    let mut after: toml::Table = out
        .parse()
        .map_err(|_| anyhow::anyhow!("invalid merged settings"))?;
    ensure!(
        after.remove("config_version").and_then(|v| v.as_integer()) == Some(VERSION),
        "invalid settings template version"
    );
    normalize(&mut after)?;
    let mut expected = before.clone();
    if !local {
        let modes = expected
            .entry("analysis")
            .or_insert_with(|| toml::Value::Table(toml::Table::new()))
            .as_table_mut()
            .context("expected analysis table")?;
        for &lang in codegraph_languages::KNOWN {
            let settings = modes
                .entry(lang)
                .or_insert_with(|| toml::Value::Table(toml::Table::new()))
                .as_table_mut()
                .context("expected settings table")?;
            settings
                .entry("mode")
                .or_insert(toml::Value::String("syntax".into()));
            settings
                .entry("dynamic_fallback")
                .or_insert(toml::Value::Boolean(false));
        }
    }
    after.retain(|key, v| {
        before.contains_key(key) || !v.as_table().is_some_and(toml::Table::is_empty)
    });
    ensure!(
        after == expected && out.len() <= 1048576,
        "settings migration would change active values"
    );
    Ok(out)
}

pub(super) fn refresh(
    path: &Path,
    local: bool,
    file: &fs::File,
    old: &str,
    entries: &toml::Table,
) -> Result<()> {
    let meta = file.metadata()?;
    // SAFETY: geteuid has no preconditions.
    if meta.uid() != unsafe { libc::geteuid() }
        || meta.nlink() != 1
        || meta.permissions().readonly()
    {
        return Ok(());
    }
    let dir = path.parent().context("missing settings directory")?;
    file.lock()?;
    let actual = path.symlink_metadata()?;
    if actual.ino() != meta.ino() || actual.dev() != meta.dev() || actual.nlink() != 1 {
        return Ok(());
    }
    let updated = merge(old, local, entries)?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    tmp.write_all(updated.as_bytes())?;
    ensure!(
        fs::read(path)? == old.as_bytes(),
        "settings changed during migration"
    );
    tmp.persist(path)?;
    Ok(())
}

#[test]
fn inline_server_tables_migrate_without_duplicate_sections() {
    for local in [false, true] {
        for section in [
            "rust",
            "python",
            "dart",
            "css",
            "html",
            "swift",
            "javascript",
        ] {
            let text = format!(
                "config_version=8\n{section}-lsp = {{enabled=true,command=['custom']}}\n[{section}]\nmode='indexed'\n"
            );
            let mut table: toml::Table = text.parse().unwrap();
            table.remove("config_version");
            normalize(&mut table).unwrap();
            let updated = merge(&text, local, &table).unwrap();
            let table: toml::Table = updated.parse().unwrap();
            assert_eq!(
                table[&format!("{section}-lsp")]["command"][0].as_str(),
                Some("custom")
            );
        }
    }
}
