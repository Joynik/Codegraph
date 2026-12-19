//! Migrate generated examples only when the on-disk schema is older.
//! Preserve active values and verify its meaning before publishing.
use super::*;
use std::collections::BTreeMap;

pub(super) const VERSION: i64 = 3;

pub(super) fn fresh(local: bool) -> String {
    if !local {
        return TEMPLATE.to_owned();
    }
    let inherited = TEMPLATE.replacen("agent = true", "# agent = true", 1);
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
            "# Project only. Re-include selected files skipped by normal discovery."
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
                if name == "idle_timeout" || name == "typescript" {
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
                key.split_once('.')
                    .map_or((current, key), |(a, b)| (a.trim(), b.trim()))
            } else {
                (current, key)
            };
            let (group, field) = match (group, field) {
                ("", "agent") => ("global", "agent"),
                ("", "prefer_project_tsc" | "trusted_projects") => ("javascript", field),
                ("", "rust" | "python" | "swift" | "typescript")
                    if !raw.split_once('=').unwrap().1.trim_start().starts_with('{') =>
                {
                    (field, "command")
                }
                ("idle_timeout", lang) => (lang, "idle_timeout"),
                (
                    "",
                    "idle_timeout" | "swift" | "rust" | "python" | "javascript" | "typescript"
                    | "global",
                ) => {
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
                        let section = if section == "typescript" {
                            "javascript"
                        } else {
                            section
                        };
                        result.fields.insert(
                            (section.into(), setting.into()),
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
                ("global" | "swift" | "rust" | "python" | "javascript" | "typescript", _) => {
                    (group, field)
                }
                _ => (current, key),
            };
            let group = if group == "typescript" {
                "javascript"
            } else {
                group
            };
            if field != key {
                let end = raw.find('=').context("missing assignment")?;
                raw.replace_range(..raw[..end].trim_end().len(), field);
            }
            result
                .fields
                .insert((group.into(), field.into()), format!("{notes}{raw}\n"));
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
        } else if line == "agent = true" {
            saved.emit(&mut out, current, "agent", "# agent = true");
        } else if let Some(key) = example(line) {
            saved.emit(&mut out, current, key, line);
        } else {
            out.push_str(line);
            out.push('\n');
        }
    }
    // Experimental sections can precede their first generated template.
    for section in [
        "analysis",
        "analysis.rust",
        "analysis.python",
        "analysis.typescript",
        "analysis.swift",
    ] {
        if let Some(header) = saved.headers.get(section) {
            out.push_str(&format!("\n{header}\n"));
            for ((group, _), raw) in &saved.fields {
                if group == section {
                    out.push_str(raw);
                }
            }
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
    if let Some(v) = expected.get_mut("swift")
        && v.is_array()
    {
        let mut swift = toml::Table::new();
        swift.insert("command".into(), v.clone());
        *v = toml::Value::Table(swift);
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
