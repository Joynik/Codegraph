//! Private diagnostics. Keep the parser separate from the public command list.
use crate::Destination;
use anyhow::{Context, Result, ensure};
use clap::{Parser, ValueEnum};
use codegraph::{Index, graph::is_configuration, language};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    fs,
    path::{Path, PathBuf},
    process::ExitCode,
};

#[derive(Clone, Copy, ValueEnum, PartialEq)]
enum Action {
    Stats,
    Diff,
}
#[derive(Parser)]
#[command(disable_help_flag = true, disable_version_flag = true)]
struct Options {
    action: Action,
    #[arg(value_parser=["difference"])]
    detail: Option<String>,
    #[arg(long, default_value = ".")]
    root: PathBuf,
    #[arg(long)]
    graph: Option<PathBuf>,
    #[arg(long)]
    config: Option<PathBuf>,
    #[arg(long)]
    json: bool,
}

pub fn run() -> ExitCode {
    let Ok(args) = Options::try_parse_from(std::env::args_os().skip(1)) else {
        eprintln!("Invalid arguments");
        return 2.into();
    };
    match args.execute() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            crate::logging::error("diagnostics", &error);
            if args.json {
                println!("{}", json!({"error":format!("{error:#}")}));
            } else {
                eprintln!("{error:#}");
            }
            1.into()
        }
    }
}

type Set = BTreeSet<String>;
const METRICS: [&str; 8] = [
    "sources",
    "configs",
    "functions",
    "signatures",
    "types",
    "pairs",
    "main_pairs",
    "test_pairs",
];
const CALLBACKS: [&str; 4] = [
    "callback_pairs",
    "passed_pairs",
    "lambda_pairs",
    "immediate_pairs",
];
#[derive(Default)]
struct Inventory {
    entries: BTreeMap<&'static str, Set>,
    counts: BTreeMap<String, usize>,
    type_kinds: BTreeMap<String, String>,
    collisions: Set,
    locations: HashMap<(bool, String), Option<usize>>,
    tests: Set,
}
fn symbol(file: &Path, line: usize, name: &str) -> String {
    format!("{}:{line} {name}", file.display())
}
fn pair(a: &str, b: &str) -> String {
    if a <= b {
        format!("{a} ↔ {b}")
    } else {
        format!("{b} ↔ {a}")
    }
}
impl Inventory {
    fn new() -> Self {
        Self {
            entries: METRICS.into_iter().map(|key| (key, Set::new())).collect(),
            ..Default::default()
        }
    }
    fn add(&mut self, kind: &'static str, value: String) {
        self.entries.entry(kind).or_default().insert(value);
    }
    fn direct(&mut self, a: &str, b: &str) {
        let partition = if self.tests.contains(a) || self.tests.contains(b) {
            "test_pairs"
        } else {
            "main_pairs"
        };
        let key = pair(a, b);
        self.add(partition, key.clone());
        self.add("pairs", key);
    }
    fn differences(&self, other: &Self, kind: &str) -> Vec<String> {
        self.entries[kind]
            .difference(&other.entries[kind])
            .map(|item| {
                if kind == "types"
                    && let Some(ty) = self.type_kinds.get(item)
                {
                    return format!("{item} ({ty})");
                }
                item.clone()
            })
            .collect()
    }
    fn totals(&self) -> BTreeMap<String, usize> {
        let mut counts = self.counts.clone();
        for (kind, items) in &self.entries {
            counts.insert(kind.to_string(), items.len());
        }
        counts
    }
    fn local(
        index: &mut Index,
        base: &Path,
        args: &mut crate::Args,
        layers: &mut Vec<String>,
        warnings: &mut Vec<String>,
    ) -> Result<Self> {
        let graph = index.graph()?;
        let mut result = Self::new();
        let cache = Index::cache_dir(base)?;
        let mut trees = 0;
        let mut bytes = 0;
        for entry in fs::read_dir(&cache)? {
            let file = entry?;
            if file.file_name().to_string_lossy().starts_with("tree-")
                && file.file_type()?.is_file()
            {
                trees += 1;
                bytes += file.metadata()?.len() as usize;
            }
        }
        result.counts.insert(
            "index_bytes".into(),
            cache.join("sources").metadata()?.len() as usize
                + cache
                    .join("changes")
                    .symlink_metadata()
                    .map_or(0, |m| m.len() as usize),
        );
        result.counts.insert("tree_files".into(), trees);
        result.counts.insert("tree_bytes".into(), bytes);
        for file in index.sources() {
            result.add("sources", file.display().to_string());
            *result
                .counts
                .entry(format!("files.{}", language(file).unwrap_or("other")))
                .or_default() += 1;
        }
        for file in graph.configs.keys() {
            result.add("configs", file.display().to_string());
        }
        for module in &graph.files {
            use codegraph::graph::AnalysisIssue;
            let mut diagnostic = |key: &str, reason: String| {
                *result
                    .counts
                    .entry(format!("incomplete.{key}"))
                    .or_default() += 1;
                if warnings.len() < 32 {
                    warnings.push(format!("{}: {reason}", module.path.display()));
                }
            };
            for issue in &module.issues {
                match issue {
                    AnalysisIssue::Syntax(line, column) => {
                        let reason = module
                            .relations
                            .iter()
                            .find(|r| r.kind == "parse-error")
                            .map_or("unrecognized construct", |r| r.detail.as_str());
                        diagnostic(
                            "syntax",
                            format!("syntax error at {line}:{column} ({reason})"),
                        )
                    }
                    AnalysisIssue::Embedded => {
                        diagnostic("embedded", "embedded source parse failed".into())
                    }
                    AnalysisIssue::FragmentLimit => {
                        diagnostic("fragment_limit", "fragment limit reached".into())
                    }
                }
            }
            if module.links_incomplete {
                if language(&module.path).is_some_and(codegraph::native::active) {
                    diagnostic("native_incomplete", "Native analysis incomplete".into());
                } else {
                    diagnostic("relation_limit", "relation limit reached".into());
                }
            }
            for r in &module.relations {
                *result
                    .counts
                    .entry(format!("relations.{}", r.kind))
                    .or_default() += 1;
                let kind = match r.kind.as_str() {
                    "struct" | "class" | "enum" | "trait" | "interface" | "type" => "types",
                    "signature" => "signatures",
                    _ => continue,
                };
                let key = symbol(&module.path, r.line, &r.symbol);
                if kind == "types" {
                    result
                        .locations
                        .entry((false, symbol(&module.path, 0, &r.symbol)))
                        .and_modify(|line| *line = None)
                        .or_insert(Some(r.line));
                    result.type_kinds.insert(key.clone(), r.kind.clone());
                }
                result.add(kind, key);
            }
        }

        let mut names = HashMap::new();
        let mut seen = BTreeSet::new();
        for (id, f) in graph.definitions() {
            if !seen.insert((id.0, f.line, &f.name)) {
                result
                    .collisions
                    .insert(symbol(&graph.files[id.0].path, f.line, &f.name));
            }
        }
        for (id, f) in graph.definitions() {
            let path = &graph.files[id.0].path;
            {
                result
                    .locations
                    .entry((true, symbol(path, 0, &f.name)))
                    .and_modify(|v| *v = None)
                    .or_insert(Some(f.line));
            }
            let mut label = symbol(path, f.line, &f.name);
            if result.collisions.contains(&label) {
                label = format!("{}:{}:{} {}", path.display(), f.line, f.col, f.label());
            }
            result.add("functions", label.clone());
            if f.test {
                result.tests.insert(label.clone());
            }
            names.insert(id, label);
        }
        // Preserve the syntax baseline before applying the same validated layers as queries.
        let mut syntax = BTreeSet::new();
        for (id, f) in graph.definitions() {
            for to in f
                .calls
                .iter()
                .filter(|c| !c.callback)
                .filter_map(|c| args.destination(c))
            {
                syntax.insert((id.min(to), id.max(to)));
            }
        }
        for (a, b) in syntax {
            result.add(
                "syntax_pairs",
                pair(
                    names.get(&a).context("invalid caller")?,
                    names.get(&b).context("invalid callee")?,
                ),
            );
        }
        result.entries.entry("syntax_pairs").or_default();
        let mut confirmed = HashMap::<PathBuf, BTreeSet<(usize, usize)>>::new();
        for ws in crate::workspace::grouped(base, args)? {
            let (root, lang) = &ws;
            if !args.saved(lang)
                || (!crate::query::semantic::path(base, root, lang)?.try_exists()?
                    && !crate::query::semantic::dynamic::path(base, root, lang)?.try_exists()?)
            {
                continue;
            }
            let loaded = crate::query::semantic::load(index, base, &ws, args);
            if let Some(layer) = loaded {
                for (file, line, col) in layer.into_call_sites() {
                    confirmed.entry(file).or_default().insert((line, col));
                }
                if !layers.contains(lang) {
                    layers.push(lang.to_owned());
                }
            } else {
                warnings.push(format!(
                    "Ignoring stale or unavailable {lang} semantic index"
                ));
            }
        }
        let graph = index.graph()?;
        for kind in CALLBACKS {
            result.entries.entry(kind).or_default();
        }
        let mut directed = BTreeSet::new();
        result.entries.entry("confirmed_pairs").or_default();
        let (mut calls, mut callbacks, mut renders) = (0, 0, 0);
        for (id, f) in graph.definitions() {
            let sites = confirmed.get(&graph.files[id.0].path);
            for site in &f.calls {
                let Some(to) = args.destination(site) else {
                    continue;
                };
                if site.callback {
                    callbacks += 1;
                    let key = pair(
                        &names[&id],
                        names.get(&to).context("invalid callback target")?,
                    );
                    result.add("callback_pairs", key.clone());
                    if site.immediate {
                        result.add("immediate_pairs", key.clone());
                    }
                    result.add(
                        if site.lambda_body {
                            "lambda_pairs"
                        } else {
                            "passed_pairs"
                        },
                        key,
                    );
                    continue;
                }
                calls += 1;
                renders += usize::from(site.render);
                if sites.is_some_and(|sites| sites.contains(&(site.line, site.col))) {
                    result.add(
                        "confirmed_pairs",
                        pair(
                            &names[&id],
                            names.get(&to).context("invalid confirmed destination")?,
                        ),
                    );
                }
                if directed.insert((id, to)) {
                    result.direct(
                        &names[&id],
                        names.get(&to).context("invalid destination in snapshot")?,
                    );
                }
            }
        }
        let effective = result.entries["pairs"]
            .union(&result.entries["immediate_pairs"])
            .cloned()
            .collect();
        result.entries.insert("effective_pairs", effective);
        for (key, value) in [
            ("call_sites", calls),
            ("callback_sites", callbacks),
            ("jsx_sites", renders),
            ("directed_pairs", directed.len()),
            ("ipc", index.edges.len()),
            ("definitions", names.len()),
            (
                "incomplete_files",
                graph
                    .files
                    .iter()
                    .filter(|m| m.incomplete || m.links_incomplete)
                    .count(),
            ),
        ] {
            result.counts.insert(key.into(), value);
        }
        Ok(result)
    }
}

#[derive(Deserialize)]
struct Export {
    nodes: Vec<Node>,
    #[serde(alias = "edges")]
    links: Vec<Link>,
    built_at_commit: Option<String>,
}
#[derive(Deserialize)]
struct Node {
    id: String,
    label: String,
    source_file: Option<String>,
    source_location: Option<String>,
    #[serde(rename = "type")]
    kind: Option<String>,
    #[serde(rename = "_callable_class")]
    class: Option<bool>,
    #[serde(rename = "_rust_declaration_count")]
    rust: Option<usize>,
}
#[derive(Deserialize)]
struct Link {
    source: String,
    target: String,
    relation: String,
}

impl Node {
    fn path<'a>(&'a self, base: &Path) -> Option<&'a Path> {
        let path = Path::new(self.source_file.as_deref().filter(|s| !s.is_empty())?);
        Some(
            path.strip_prefix(base)
                .or_else(|_| path.strip_prefix("."))
                .unwrap_or(path),
        )
    }
}

// Read only indexed files. Do not silently move stale calls to another line.
struct SourceLines {
    text: String,
    offsets: Vec<usize>,
}
impl SourceLines {
    fn new(text: String) -> Self {
        let offsets = std::iter::once(0)
            .chain(text.match_indices('\n').map(|(i, _)| i + 1))
            .collect();
        Self { text, offsets }
    }
    fn line(&self, n: usize) -> Option<&str> {
        let start = *self.offsets.get(n.checked_sub(1)?)?;
        let end = self.offsets.get(n).copied().unwrap_or(self.text.len());
        Some(self.text[start..end].trim())
    }
    fn decorated(&self, start: usize, end: usize) -> bool {
        start < end
            && end - start <= 16
            && (start..end).all(|n| {
                self.line(n)
                    .is_some_and(|s| s.starts_with('@') || s.starts_with("#[") && s.ends_with(']'))
            })
    }
    fn has_name(&self, line: usize, name: &str) -> bool {
        self.line(line).is_some_and(|s| {
            s.split(|c: char| c != '_' && !c.is_alphanumeric())
                .any(|part| part == name)
        })
    }
}

impl Export {
    fn compare(
        &self,
        base: &Path,
        local: &Inventory,
        warnings: &mut Vec<String>,
    ) -> Result<Inventory> {
        let mut result = Inventory::new();
        let mut functions = HashMap::new();
        let mut ids = BTreeSet::new();
        let mut skipped = 0;
        // Only compare declarations within the same file, kind and unique name.
        let mut counts = HashMap::new();
        for node in &self.nodes {
            if let Some(path) = node.path(base) {
                let name = node.label.strip_suffix("()");
                let key = (
                    name.is_some(),
                    symbol(path, 0, name.unwrap_or(&node.label).trim_start_matches('.')),
                );
                *counts.entry(key).or_insert(0usize) += 1;
            }
        }
        let mut sources = HashMap::new();
        for node in &self.nodes {
            ensure!(ids.insert(&node.id), "duplicate node ID in Graphify graph");
            let Some(path) = node.path(base) else {
                continue;
            };
            if is_configuration(path) {
                result.add("configs", path.display().to_string());
                continue;
            }
            if language(path).is_none() {
                continue;
            }
            result.add("sources", path.display().to_string());
            let typed = node.class == Some(true)
                || node.rust.is_some()
                || matches!(
                    node.kind.as_deref(),
                    Some("class" | "struct" | "type" | "interface" | "enum" | "trait")
                );
            let callable = node.label.strip_suffix("()");
            if callable.is_none() && !typed {
                continue;
            }
            let Some(line) = node
                .source_location
                .as_deref()
                .and_then(|s| {
                    s.trim_start_matches('L')
                        .split([':', '-'])
                        .next()?
                        .parse::<usize>()
                        .ok()
                })
                .filter(|l| *l != 0)
            else {
                skipped += 1;
                continue;
            };
            let name = callable.unwrap_or(&node.label).trim_start_matches('.');
            let mut line = line;
            let key = (callable.is_some(), symbol(path, 0, name));
            let actual = local.locations.get(&key).copied().flatten();
            if actual != Some(line)
                && counts.get(&key) == Some(&1)
                && local.entries["sources"].contains(&path.display().to_string())
                && path
                    .components()
                    .all(|p| matches!(p, std::path::Component::Normal(_)))
                && !name.is_empty()
                && name.chars().all(|c| c == '_' || c.is_alphanumeric())
                && (warnings.len() < 32 || actual.is_some())
            {
                // Bound the cache for large or extensively outdated exports.
                if sources.len() >= 4 && !sources.contains_key(path) {
                    sources.clear();
                }
                let source = sources.entry(path).or_insert_with(|| {
                    codegraph::source::read(base, &base.join(path))
                        .ok()
                        .map(SourceLines::new)
                });
                if let Some(source) = source {
                    if let Some(decl) = actual.filter(|&decl| source.decorated(line, decl)) {
                        line = decl;
                    } else if warnings.len() < 32 && !source.has_name(line, name) {
                        let reason = actual.map_or_else(
                            || "symbol absent at this location".into(),
                            |at| format!("current declaration at line {at}"),
                        );
                        warnings.push(format!(
                            "Possibly stale Graphify symbol {} ({reason})",
                            symbol(path, line, name)
                        ));
                    }
                }
            }
            let label = symbol(path, line, name);
            if typed && callable.is_none() {
                if let Some(ty) = node.kind.as_deref().filter(|k| {
                    matches!(
                        *k,
                        "class" | "struct" | "type" | "interface" | "enum" | "trait"
                    )
                }) {
                    result.type_kinds.insert(label.clone(), ty.into());
                }
                result.add("types", label);
            } else if local.entries["signatures"].contains(&label)
                && !local.entries["functions"].contains(&label)
            {
                result.add("signatures", label);
            } else {
                let label = if local.collisions.contains(&label) {
                    warnings.push(format!(
                        "Ambiguous Graphify method {label}, kept as a distinct node"
                    ));
                    format!("{label} [{}]", node.id)
                } else {
                    label
                };
                if codegraph::is_test_file(path) || local.tests.contains(&label) {
                    result.tests.insert(label.clone());
                }
                functions.insert(&node.id, label.clone());
                result.add("functions", label);
            }
        }
        for link in &self.links {
            if link.relation != "calls" {
                continue;
            }
            ensure!(
                ids.contains(&link.source) && ids.contains(&link.target),
                "dangling call edge in Graphify graph"
            );
            if let (Some(a), Some(b)) = (functions.get(&link.source), functions.get(&link.target)) {
                result.direct(a, b);
            }
        }
        if skipped > 0 {
            warnings.push(format!(
                "Skipped {skipped} Graphify symbols without usable source lines"
            ));
        }
        Ok(result)
    }
}

// A marker alone can outlive a successful rebuild. Keep the warning unless
// revision, event order and the source manifest independently agree.
fn stale_marker(base: &Path, graph: &Path, index: &Index, export: &Export) -> Option<bool> {
    let revision = index.indexed_commit()?;
    if revision.is_empty() || export.built_at_commit.as_deref() != Some(revision) {
        return Some(false);
    }
    let modified = |path: &Path| {
        fs::symlink_metadata(path)
            .ok()
            .filter(|m| m.is_file())?
            .modified()
            .ok()
    };
    let built = modified(graph)?;
    if modified(&graph.with_file_name("needs_update"))? >= built {
        return Some(false);
    }
    let file = graph.with_file_name("manifest.json");
    let meta = fs::symlink_metadata(&file).ok()?;
    if !meta.is_file() || meta.len() > 16 * 1024 * 1024 {
        return None;
    }
    #[derive(Deserialize)]
    struct Entry {
        mtime: f64,
    }
    let manifest: BTreeMap<PathBuf, Entry> = serde_json::from_slice(&fs::read(file).ok()?).ok()?;
    if manifest.is_empty() || index.sources().any(|path| !manifest.contains_key(path)) {
        return Some(false);
    }
    for (path, entry) in manifest {
        if path
            .components()
            .any(|part| !matches!(part, std::path::Component::Normal(_)))
        {
            return None;
        }
        let path = base.join(path);
        if path.canonicalize().ok()? != path {
            return None;
        }
        let stamp = modified(&path)?;
        if stamp > built
            || (stamp
                .duration_since(std::time::UNIX_EPOCH)
                .ok()?
                .as_secs_f64()
                - entry.mtime)
                .abs()
                > 0.000001
        {
            return Some(false);
        }
    }
    Some(true)
}

impl Options {
    fn execute(&self) -> Result<()> {
        ensure!(
            self.action == Action::Diff || self.detail.is_none() && self.graph.is_none(),
            "Unexpected comparison options"
        );
        let base = self.root.canonicalize()?;
        let graph = base.join(
            self.graph
                .as_deref()
                .unwrap_or(Path::new("graphify-out/graph.json")),
        );
        let export = if self.action == Action::Diff {
            let context = || format!("Cannot load {}", graph.display());
            Some(
                serde_json::from_reader::<_, Export>(std::io::BufReader::new(
                    fs::File::open(&graph).with_context(context)?,
                ))
                .with_context(context)?,
            )
        } else {
            None
        };
        let mut index = Index::require(&base)?;
        let mut warnings = Vec::new();
        let mut layers = Vec::new();
        let mut args = crate::Args::try_parse_from(["codegraph", "index"])?;
        args.root = Some(base.clone());
        args.config = self.config.clone();
        args.policies = crate::settings::options(&base, args.config.as_deref())?.policies;
        let local = Inventory::local(&mut index, &base, &mut args, &mut layers, &mut warnings)?;
        let counts = local.totals();
        let mut data = json!({"codegraph":counts,"indexed_commit":index.indexed_commit(),"semantic_layers":layers});
        let mut recoveries = Vec::new();
        for module in &index.graph()?.files {
            for note in module
                .relations
                .iter()
                .filter(|note| note.kind == "parser-recovery")
            {
                if recoveries.len() == 32 {
                    break;
                }
                if !self.json {
                    println!(
                        "Recovered {}:{}:{} ({})",
                        module.path.display(),
                        note.line,
                        note.column,
                        note.detail
                    );
                }
                recoveries.push(json!({"file":module.path,"line":note.line,"column":note.column,"construct":note.detail}));
            }
        }
        data["recoveries"] = Value::Array(recoveries);
        if !self.json {
            println!(
                "Semantic layers: {}",
                if layers.is_empty() {
                    "none (syntax only)".to_owned()
                } else {
                    layers.join(", ")
                }
            );
        }
        if let Some(export) = export {
            if graph.with_file_name("needs_update").exists()
                && stale_marker(&base, &graph, &index, &export) != Some(true)
            {
                warnings.push("Graphify has a needs_update marker".into());
            }
            if let (Some(a), Some(b)) = (index.indexed_commit(), &export.built_at_commit)
                && a != b
            {
                warnings.push(format!(
                    "Different index revisions: Codegraph {a}, Graphify {b}"
                ));
            }
            let other = export.compare(&base, &local, &mut warnings)?;
            data["graphify"] = json!(other.totals());
            data["graphify_commit"] = json!(export.built_at_commit);
            if !self.json {
                println!(
                    "{:<15} {:>10} {:>10} {:>9} {:>9} {:>9}",
                    "Metric", "Codegraph", "Graphify", "Shared", "CG only", "GF only"
                );
            }
            // Both baselines use the same undirected Graphify call set.
            let baselines = ["effective_pairs", "syntax_pairs", "confirmed_pairs"]
                .into_iter()
                .filter(|kind| *kind != "confirmed_pairs" || !layers.is_empty());
            for kind in METRICS.into_iter().chain(baselines) {
                let other_kind = if !METRICS.contains(&kind) {
                    "pairs"
                } else {
                    kind
                };
                let (a, b) = (&local.entries[kind], &other.entries[other_kind]);
                data["graphify"][kind] = json!(b.len());
                let shared = a.intersection(b).count();
                data["shared"][kind] = json!(shared);
                if !self.json {
                    println!(
                        "{kind:<15} {:>10} {:>10} {shared:>9} {:>9} {:>9}",
                        a.len(),
                        b.len(),
                        a.len() - shared,
                        b.len() - shared
                    );
                }
                if self.detail.is_some() && METRICS.contains(&kind) {
                    data["details"][kind] = json!({
                        "codegraph_only":local.differences(&other,kind),
                        "graphify_only":other.differences(&local,kind)
                    });
                }
            }
            // Graphify indirect_call is not a registration or a lambda body.
            if !self.json {
                println!("\nCodegraph callbacks (overlapping sets)");
            }
            for kind in CALLBACKS {
                if !self.json {
                    println!("{kind:<15} {:>10}", local.entries[kind].len());
                }
                if self.detail.is_some() {
                    data["callbacks"][kind] = json!(local.entries[kind]);
                }
            }
            if !self.json && self.detail.is_some() {
                for (side, title) in [
                    ("codegraph_only", "Codegraph"),
                    ("graphify_only", "Graphify"),
                ] {
                    println!("\nOnly in {title}");
                    for kind in METRICS.into_iter().filter(|k| *k != "pairs") {
                        for item in data["details"][kind][side]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter_map(Value::as_str)
                        {
                            println!("{kind:<12} {item}");
                        }
                    }
                }
            }
        } else if !self.json {
            println!("{:<26} {:>10}", "Metric", "Codegraph");
            for (name, value) in counts {
                println!("{name:<26} {value:>10}");
            }
        }
        if self.json {
            data["warnings"] = json!(warnings);
            println!("{data}");
        } else {
            for warning in warnings {
                eprintln!("Warning: {warning}");
            }
        }
        Ok(())
    }
}
