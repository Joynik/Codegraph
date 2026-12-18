//! Private diagnostics. Keep the parser separate from the public command list.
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
const METRICS: [&str; 6] = [
    "sources",
    "configs",
    "functions",
    "signatures",
    "types",
    "pairs",
];
#[derive(Default)]
struct Inventory {
    entries: BTreeMap<&'static str, Set>,
    counts: BTreeMap<String, usize>,
    type_kinds: BTreeMap<String, String>,
    collisions: Set,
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
    fn local(index: &Index, base: &Path) -> Result<Self> {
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
                    result.type_kinds.insert(key.clone(), r.kind.clone());
                }
                result.add(kind, key);
            }
        }
        let mut directed = BTreeSet::new();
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
            let mut label = symbol(path, f.line, &f.name);
            if result.collisions.contains(&label) {
                label = format!("{}:{}:{} {}", path.display(), f.line, f.col, f.label());
            }
            result.add("functions", label.clone());
            names.insert(id, label);
        }
        let (mut calls, mut callbacks, mut renders) = (0, 0, 0);
        for (id, f) in graph.definitions() {
            for site in &f.calls {
                let Some(to) = site.to else { continue };
                if site.callback {
                    callbacks += 1;
                    continue;
                }
                calls += 1;
                renders += usize::from(site.render);
                if directed.insert((id, to)) {
                    result.add(
                        "pairs",
                        pair(
                            &names[&id],
                            names.get(&to).context("invalid destination in snapshot")?,
                        ),
                    );
                }
            }
        }
        for (key, value) in [
            ("call_sites", calls),
            ("callback_sites", callbacks),
            ("jsx_sites", renders),
            ("directed_pairs", directed.len()),
            ("ipc", index.edges.len()),
            ("definitions", names.len()),
            (
                "incomplete_files",
                graph.files.iter().filter(|m| m.incomplete).count(),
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
        for node in &self.nodes {
            ensure!(ids.insert(&node.id), "duplicate node ID in Graphify graph");
            let Some(file) = node.source_file.as_deref().filter(|s| !s.is_empty()) else {
                continue;
            };
            let path = Path::new(file);
            let path = path
                .strip_prefix(base)
                .or_else(|_| path.strip_prefix("."))
                .unwrap_or(path);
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
            let label = symbol(
                path,
                line,
                callable.unwrap_or(&node.label).trim_start_matches('.'),
            );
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
                result.add("pairs", pair(a, b));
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
        let index = Index::require(&base)?;
        let local = Inventory::local(&index, &base)?;
        let counts = local.totals();
        let mut data = json!({"codegraph":counts,"indexed_commit":index.indexed_commit()});
        if let Some(export) = export {
            let mut warnings = Vec::new();
            if graph.with_file_name("needs_update").exists() {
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
            data["warnings"] = json!(warnings);
            if !self.json {
                for warning in warnings {
                    eprintln!("Warning: {warning}");
                }
                println!(
                    "{:<15} {:>10} {:>10} {:>9} {:>9} {:>9}",
                    "Metric", "Codegraph", "Graphify", "Shared", "CG only", "GF only"
                );
            }
            for kind in METRICS {
                let (a, b) = (&local.entries[kind], &other.entries[kind]);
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
                if self.detail.is_some() {
                    data["details"][kind] = json!({
                        "codegraph_only":local.differences(&other,kind),
                        "graphify_only":other.differences(&local,kind)
                    });
                }
            }
            if !self.json && self.detail.is_some() {
                for (side, title) in [
                    ("codegraph_only", "Codegraph"),
                    ("graphify_only", "Graphify"),
                ] {
                    println!("\nOnly in {title}");
                    for kind in METRICS {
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
            println!("{data}");
        }
        Ok(())
    }
}
