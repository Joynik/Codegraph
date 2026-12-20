//! Render borrowed rows without copying the graph or invoking an analyzer.
use anyhow::Result;
use clap::ValueEnum;
use codegraph_cli::Args;
use codegraph_languages::language;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashMap},
    fmt::Write,
    path::Path,
};
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Hash)]
pub struct IpcDestination {
    pub command: String,
    pub definition: String,
    pub registration: String,
}
#[derive(Serialize, Deserialize, Clone)]
pub struct Row {
    pub target: String,
    pub kind: String,
    pub symbol: String,
    pub site: String,
    pub detail: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tauri: Option<IpcDestination>,
}
impl Row {
    // Keep rows intact and in source order. Rank only when a limit forces selection.
    pub fn effect_priority(&self) -> u8 {
        match self.kind.as_str() {
            "guard?effectgraph" => 4,
            "shared?effectgraph" => 5,
            "flow?effectgraph" | "peer-flow?effectgraph" => {
                if self.detail.contains("if→") {
                    6
                } else if self.detail.contains("(0o") {
                    7
                } else if self.detail.contains("except@") || self.detail.contains("finally@") {
                    9
                } else {
                    10
                }
            }
            "write?effectgraph"
            | "delete?effectgraph"
            | "state?effectgraph"
            | "database?effectgraph"
            | "event?effectgraph"
            | "network?effectgraph"
            | "process?effectgraph" => 8,
            _ if self.kind.contains('?') => 12,
            _ => 11,
        }
    }

    pub fn focused(&self, args: &Args) -> bool {
        args.focus.as_deref().is_none_or(|name| {
            self.symbol == name || (self.symbol.is_empty() && self.target == name)
        })
    }
    pub fn is_indexed(&self) -> bool {
        self.kind.ends_with("ipc") || self.kind.ends_with("graph")
    }
}
pub fn split_site(site: &str) -> Option<(&str, &str)> {
    site.rsplit_once(':')?.0.rsplit_once(':')
}

pub struct View<'a> {
    pub rows: &'a [Row],
    pub errors: &'a [String],
    pub corrections: &'a BTreeMap<String, String>,
    pub suggestions: &'a BTreeMap<String, Vec<String>>,
    pub context: &'a BTreeMap<String, BTreeMap<usize, String>>,
    pub tests: &'a BTreeMap<String, usize>,
    pub omitted: usize,
    pub omitted_context_lines: usize,
}
impl View<'_> {
    pub fn render<T: Serialize>(&self, args: &Args, report: &T) -> Result<String> {
        if args.json {
            #[derive(Serialize)]
            struct Response<'a, T> {
                status: &'static str,
                #[serde(flatten)]
                report: &'a T,
            }
            let found = self.rows.iter().any(|r| r.kind != "none") || !self.tests.is_empty();
            let status = if !found && !self.errors.is_empty() {
                "error"
            } else if !self.errors.is_empty() || self.omitted > 0 || self.omitted_context_lines > 0
            {
                "partial"
            } else if found {
                "found"
            } else {
                "none"
            };
            return Ok(serde_json::to_string(&Response { status, report })? + "\n");
        }
        let mut text = String::new();
        for (requested, actual) in self.corrections {
            writeln!(text, "owner: {requested} → {actual}")?;
        }
        for (name, hints) in self.suggestions {
            if args.agent
                && args.targets.len() == 1
                && let [hint] = hints.as_slice()
                && let Some((symbol, site)) = hint.split_once(' ')
                && symbol
                    .chars()
                    .all(|c| c.is_alphanumeric() || matches!(c, '_' | '.'))
                && let Some(mode) = args.mode.to_possible_value()
            {
                let effects = if args.effects { " --effects" } else { "" };
                writeln!(text, "try {} {symbol}{effects} ({site})", mode.get_name())?;
            } else {
                writeln!(text, "try {name}: {}", hints.join(" | "))?;
            }
        }
        let mut counts = std::collections::BTreeMap::new();
        for r in self.rows {
            if let Some((path, _)) = split_site(&r.site) {
                *counts.entry(path).or_insert(0usize) += 1;
            }
        }
        let mut aliases = HashMap::new();
        for (path, n) in counts {
            if (n >= 3
                || (args.agent && (self.context.contains_key(path) || (args.effects && n >= 2))))
                && path.len() > 12
            {
                let alias = format!("@{}", aliases.len() + 1);
                writeln!(text, "{alias} {path}")?;
                aliases.insert(path, alias);
            }
        }
        if args.compact {
            compact(&mut text, self.rows, &aliases, args.agent)?;
        } else {
            let mut rows = self.rows.iter().peekable();
            let mut last = "";
            while let Some(r) = rows.next() {
                if last != r.target {
                    writeln!(text, "{}", r.target)?;
                    last = &r.target;
                }
                let mut sites = r.site.clone();
                if (r.kind.contains('←') || r.kind.contains('→'))
                    && let Some((path, _)) = r
                        .site
                        .rsplit_once(':')
                        .and_then(|(s, _)| s.rsplit_once(':'))
                {
                    while let Some(next) = rows.peek() {
                        if next.target != r.target
                            || next.kind != r.kind
                            || next.symbol != r.symbol
                            || next.detail != r.detail
                        {
                            break;
                        }
                        let Some(tail) = next
                            .site
                            .strip_prefix(path)
                            .and_then(|s| s.strip_prefix(':'))
                        else {
                            break;
                        };
                        sites.push(',');
                        sites.push_str(tail);
                        rows.next();
                    }
                }
                if let Some((path, _)) = split_site(&r.site)
                    && let Some(alias) = aliases.get(path)
                {
                    sites.replace_range(..path.len(), alias);
                }
                let detail = if let Some(ipc) = &r.tauri {
                    format!(
                        "→ {} {} via {}",
                        ipc.command, ipc.definition, ipc.registration
                    )
                } else {
                    r.detail
                        .strip_prefix("calls ")
                        .map(|n| format!("→{n}"))
                        .unwrap_or_else(|| r.detail.clone())
                };
                writeln!(
                    text,
                    "{}",
                    format!("{} {} {} {}", r.kind, r.symbol, sites, detail).trim_end()
                )?;
            }
        }
        for (name, count) in self.tests {
            writeln!(text, "{name}: {count} test sites (--tests)")?;
        }
        if self.omitted > 0 {
            writeln!(text, "+{} rows omitted; traversal incomplete", self.omitted)?;
        }
        for (path, lines) in self.context {
            let label = aliases.get(path.as_str()).unwrap_or(path);
            writeln!(text, "[{label}]")?;
            if args.agent && (args.targets.len() > 1 || args.effects) {
                let mut sites = HashMap::<&str, Vec<usize>>::new();
                for (&n, line) in lines {
                    sites.entry(line).or_default().push(n);
                }
                for line in lines.values() {
                    if let Some(numbers) = sites.remove(line.as_str()) {
                        for (i, n) in numbers.iter().enumerate() {
                            if i > 0 {
                                text.push(',');
                            }
                            write!(text, "{n}")?;
                        }
                        writeln!(text, " {line}")?;
                    }
                }
            } else {
                for (n, line) in lines {
                    writeln!(text, "{n} {line}")?;
                }
            }
        }
        if self.omitted_context_lines > 0 {
            writeln!(
                text,
                "+{} context lines omitted",
                self.omitted_context_lines
            )?;
        }
        Ok(text)
    }
}
fn edge_detail(r: &Row) -> (&str, &str) {
    [" shared", " recursive", " depth-limit"]
        .into_iter()
        .zip(["*", "↻", "!"])
        .find_map(|(suffix, mark)| r.detail.strip_suffix(suffix).map(|d| (d, mark)))
        .unwrap_or((&r.detail, ""))
}

pub fn flow_row(kind: &str) -> bool {
    matches!(
        kind,
        "guard?effectgraph" | "flow?effectgraph" | "peer-flow?effectgraph" | "shared?effectgraph"
    )
}

// Depth and traversal marks belong to each route. A shared edge must still
// match the parent, symbol, source position, direction and evidence origin.
fn edge_key(r: &Row) -> (&str, &str, &str, &str, Option<&IpcDestination>) {
    let kind = r.kind.trim_start_matches(|c: char| c.is_ascii_digit());
    let detail = if flow_row(kind) {
        r.detail.as_str()
    } else if kind.ends_with("?effectgraph") && r.detail.starts_with("depth=") {
        ""
    } else {
        edge_detail(r).0
    };
    (kind, &r.site, &r.symbol, detail, r.tauri.as_ref())
}

// Preserve each coordinate and its traversal marker. Group by actual source
// path, direction and parent so identical names in other files stay separate.
fn compact(
    text: &mut String,
    rows: &[Row],
    aliases: &HashMap<&str, String>,
    agent: bool,
) -> std::fmt::Result {
    let mut shared = HashMap::new();
    if agent && rows.first().map(|r| &r.target) != rows.last().map(|r| &r.target) {
        for r in rows {
            if r.kind.contains(['←', '→'])
                || r.kind.ends_with("ipc")
                || flow_row(&r.kind)
                || (r.kind.ends_with("?effectgraph") && r.detail.starts_with("depth="))
            {
                let entry = shared.entry(edge_key(r)).or_insert((&r.target, false, 0));
                entry.1 |= entry.0 != &r.target;
            }
        }
    }
    let mut next_id = 1;
    for batch in rows.chunk_by(|a, b| a.target == b.target) {
        let target = &batch[0].target;
        writeln!(text, "{target}")?;
        let owner = target.rsplit_once('.').map(|(prefix, _)| prefix);
        let mut names = HashMap::new();
        for name in batch.iter().flat_map(|r| [&r.symbol, &r.target]) {
            let leaf = name.rsplit('.').next().unwrap_or(name);
            names
                .entry(leaf)
                .and_modify(|unique| {
                    if *unique != Some(name.as_str()) {
                        *unique = None;
                    }
                })
                .or_insert(Some(name.as_str()));
        }
        let shorten = |name: &str| {
            if let Some((prefix, leaf)) = name.rsplit_once('.')
                && owner == Some(prefix)
                && names.get(leaf) == Some(&Some(name))
            {
                return names.get_key_value(leaf).map(|(key, _)| *key);
            }
            None
        };
        #[derive(PartialEq)]
        enum Entry<'a> {
            Symbol(&'a str),
            Effect(&'a str),
        }
        let mut groups: Vec<(String, Vec<(Entry<'_>, String)>)> = Vec::new();
        let mut positions = HashMap::new();
        let definition = batch.iter().find(|r| r.kind == "def");
        let mut summaries = Vec::new();
        for r in batch {
            if agent
                && matches!(
                    r.kind.as_str(),
                    "source-order?effectgraph" | "stages?effectgraph"
                )
                && definition.is_some_and(|d| {
                    d.site == r.site && (r.symbol == *target || d.symbol == r.symbol)
                })
            {
                summaries.push(r);
                continue;
            }
            let Some((path, _)) = split_site(&r.site) else {
                writeln!(text, "{}", r.kind)?;
                continue;
            };
            let file = aliases.get(path).map_or(path, String::as_str);
            let coords = &r.site[path.len() + 1..];
            let mut kind = r
                .kind
                .replace("?effectgraph", "?")
                .replace("nativegraph", "n")
                .replace("lspgraph", "l")
                .replace("graph", "g");
            if kind.ends_with(['←', '→']) {
                kind.push('l');
            }
            if let Some(ipc) = &r.tauri {
                let command = if ipc.command == *target {
                    String::new()
                } else {
                    format!("{} ", ipc.command)
                };
                groups.push((
                    format!(
                        "{kind} {} {file}:{coords} → {command}{} via {}",
                        r.symbol, ipc.definition, ipc.registration
                    ),
                    Vec::new(),
                ));
                continue;
            }
            if flow_row(&r.kind) {
                if !shared.is_empty()
                    && let Some((_, true, id)) = shared.get_mut(&edge_key(r))
                {
                    if *id != 0 {
                        groups.push((format!("{kind} #{id}"), Vec::new()));
                        continue;
                    }
                    *id = next_id;
                    next_id += 1;
                    write!(kind, " #{id}")?;
                }
                groups.push((
                    format!(
                        "{kind} {file}:{} {} {}",
                        coords.split(':').next().unwrap_or(coords),
                        r.symbol,
                        r.detail
                    ),
                    Vec::new(),
                ));
                continue;
            }
            if r.kind == "def" {
                writeln!(text, "def {file}:{coords}")?;
                continue;
            }
            if !shared.is_empty()
                && let Some((_, true, id)) = shared.get_mut(&edge_key(r))
            {
                let (relation, mark) = edge_detail(r);
                let header = if *id == 0 {
                    *id = next_id;
                    next_id += 1;
                    let parent = r.tauri.as_ref().map_or(relation, |t| &t.command);
                    format!("{kind} #{id} {parent} {file} {} {coords}{mark}", r.symbol)
                } else if r.kind.ends_with("?effectgraph") {
                    format!("{kind} {relation} #{id}")
                } else {
                    format!("{kind} #{id}{mark}")
                };
                groups.push((header, Vec::new()));
                continue;
            }
            if r.kind.ends_with("ipc") {
                let k = format!(
                    "{kind} {}",
                    r.tauri.as_ref().map_or(&r.detail, |t| &t.command)
                );
                groups.push((
                    k,
                    vec![(Entry::Symbol(&r.symbol), format!("{file}:{coords}"))],
                ));
                continue;
            }
            let (detail, mark) = edge_detail(r);
            let parent = detail
                .strip_prefix("calls ")
                .or_else(|| detail.strip_prefix("from "));
            let relation = match parent {
                Some(p)
                    if (kind.starts_with("1←") || kind.starts_with("1→"))
                        && (p == target || target.rsplit('.').next() == Some(p)) =>
                {
                    ""
                }
                Some(p) => shorten(p).unwrap_or(p),
                None if matches!(r.kind.as_str(), "ref" | "impl?") => "",
                None => detail,
            };
            let (header, entry) = if agent
                && r.detail.starts_with("depth=")
                && let Some(op) = r.kind.strip_suffix("?effectgraph")
                && language(Path::new(path)) == Some("python")
            {
                (
                    format!("{} {file} {}", r.detail, r.symbol),
                    Entry::Effect(op),
                )
            } else {
                let header = if relation.is_empty() {
                    format!("{kind} {file}")
                } else {
                    format!("{kind} {relation} {file}")
                };
                (header, Entry::Symbol(&r.symbol))
            };
            let idx = *positions.entry(header.clone()).or_insert_with(|| {
                groups.push((header, Vec::new()));
                groups.len() - 1
            });
            let entries = &mut groups[idx].1;
            if let Some((_, sites)) = entries.iter_mut().find(|(name, _)| *name == entry) {
                write!(sites, ",{coords}{mark}")?;
            } else {
                entries.push((entry, format!("{coords}{mark}")));
            }
        }
        for (header, entries) in groups {
            write!(text, "{header}")?;
            for (index, (name, sites)) in entries.into_iter().enumerate() {
                let name = match name {
                    Entry::Effect(op) => {
                        write!(text, " {op}?{sites}")?;
                        continue;
                    }
                    Entry::Symbol(name) => name,
                };
                if index > 0 {
                    text.push_str(" |");
                }
                if !name.is_empty() {
                    write!(text, " {}", shorten(name).unwrap_or(name))?;
                }
                write!(text, " {sites}")?;
            }
            writeln!(text)?;
        }
        for row in summaries {
            writeln!(
                text,
                "{} {}",
                row.kind.trim_end_matches("effectgraph"),
                row.detail
            )?;
        }
    }
    Ok(())
}
