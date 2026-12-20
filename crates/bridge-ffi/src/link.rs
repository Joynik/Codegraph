use super::*;
use Role::*;
type Site<'a> = (usize, &'a Endpoint);

#[derive(Default)]
pub struct Edges {
    pub rows: std::collections::BTreeSet<Edge>,
    pub counts: HashMap<usize, usize>,
}
#[derive(PartialEq, Eq, Ord, PartialOrd)]
pub struct Edge {
    pub file: usize,
    pub line: usize,
    pub column: usize,
    pub kind: String,
    pub symbol: String,
    pub detail: String,
}
impl Edges {
    fn add(&mut self, g: &impl Inputs, kind: &str, symbol: &str, from: Site, to: Site) {
        if language(g.path(from.0)) == language(g.path(to.0)) {
            return;
        }
        let count = self.counts.entry(from.0).or_default();
        if *count >= LIMIT * 4 {
            *count = LIMIT * 4 + 1;
            return;
        }
        if self.rows.insert(Edge {
            file: from.0,
            line: from.1.line,
            column: from.1.column,
            kind: kind.into(),
            symbol: symbol.into(),
            detail: format!("{}:{}:{}", g.path(to.0).display(), to.1.line, to.1.column),
        }) {
            *count += 1
        }
    }
}
type Schemas<'a> = HashMap<&'a str, Option<Site<'a>>>;
fn keys(e: &Endpoint, types: &Schemas, depth: usize, budget: &mut usize) -> Option<Vec<String>> {
    if depth == 0 {
        return None;
    }
    let Schema {
        keys: fields,
        flatten,
        ..
    } = &e.role
    else {
        return None;
    };
    *budget = budget.checked_sub(fields.len() + 1)?;
    let mut out = fields.clone();
    for base in flatten {
        let (_, inner) = types.get(base.as_str())?.as_ref()?;
        out.extend(keys(inner, types, depth - 1, budget)?);
        if out.len() > 128 {
            return None;
        }
    }
    out.sort();
    if out.windows(2).any(|p| p[0] == p[1]) {
        return None;
    }
    Some(out)
}
fn unique<'a, K: std::hash::Hash + Eq>(
    map: &mut HashMap<K, Option<Site<'a>>>,
    key: K,
    site: Site<'a>,
) {
    map.entry(key)
        .and_modify(|x| *x = None)
        .or_insert(Some(site));
}

fn process(
    g: &impl Inputs,
    artifacts: &[Artifact],
    paths: &HashMap<PathBuf, usize>,
    from: Site,
    edges: &mut Edges,
) {
    let (i, e) = from;
    let Start { target, .. } = &e.role else {
        return;
    };
    let file = g.path(i);
    let group = match target {
        Target::Script(path) => {
            let root = file
                .ancestors()
                .skip(1)
                .find(|p| g.config(&p.join("Cargo.toml")))
                .unwrap_or(Path::new(""));
            let Some(&j) = paths.get(&root.join(path)) else {
                return;
            };
            let top = Endpoint {
                line: 1,
                column: 1,
                role: Entry,
            };
            edges.add(
                g,
                "process-entry",
                path.to_str().unwrap_or("script"),
                from,
                (j, &top),
            );
            endpoints(g, from, &[j], edges);
            return;
        }
        Target::Compiled | Target::Bundle(_) => {
            let mut matches = artifacts.iter().filter(|a| {
                a.file == i
                    && match target {
                        Target::Script(_) => false,
                        Target::Compiled => a.kind == "launches" && a.line == e.line,
                        Target::Bundle(sites) => {
                            a.kind == "embeds" && g.installed(i, e.line, sites, a.line)
                        }
                    }
            });
            let Some(build) = matches.next() else { return };
            if matches.next().is_some() {
                return;
            }
            let Some(entry) = single(build.inputs.iter().flat_map(|&j| {
                g.endpoints(j)
                    .iter()
                    .filter(|p| matches!(p.role, Entry))
                    .map(move |e| (j, e))
            })) else {
                return;
            };
            edges.add(g, "process-entry", &build.name, from, entry);
            &build.inputs
        }
    };

    endpoints(g, from, group, edges)
}
fn endpoints(g: &impl Inputs, from: Site, group: &[usize], edges: &mut Edges) {
    let Start {
        args,
        input,
        output,
        ..
    } = &from.1.role
    else {
        return;
    };
    let mut seen = std::collections::HashSet::new();
    for &j in group {
        for p in g.endpoints(j) {
            match &p.role {
                Arg(pos) if *pos < args.len() && seen.insert(*pos) => {
                    let at = Endpoint {
                        line: args[*pos].0,
                        column: args[*pos].1,
                        role: Arg(*pos),
                    };
                    edges.add(
                        g,
                        "process-arg",
                        &format!("argv[{}]", pos + 1),
                        (from.0, &at),
                        (j, p),
                    );
                }
                Input if *input => edges.add(g, "stdio", "stdin", from, (j, p)),
                Output if *output => edges.add(g, "stdio", "stdout", (j, p), from),
                _ => {}
            }
        }
    }
}
pub fn link(g: &impl Inputs, paths: &HashMap<PathBuf, usize>, artifacts: &[Artifact]) -> Edges {
    let mut exports = HashMap::new();
    let mut listeners = HashMap::new();
    let mut writers = HashMap::new();
    let mut schemas = Schemas::new();
    let mut edges = Edges::default();
    let sites = || (0..g.count()).flat_map(|i| g.endpoints(i).iter().map(move |e| (i, e)));
    for site in sites() {
        match &site.1.role {
            Export(name) => unique(&mut exports, name, site),
            Listen(key) => unique(&mut listeners, key, site),
            Write(key) => unique(&mut writers, key, site),
            Schema {
                name, encode: true, ..
            } => unique(&mut schemas, name, site),
            _ => {}
        }
    }
    for site in sites() {
        match &site.1.role {
            Import(name) => {
                if let Some(Some(other)) = exports.get(name) {
                    edges.add(g, "ffi-symbol", name, site, *other)
                }
            }
            Connect(key) => {
                if let Some(Some(other)) = listeners.get(key) {
                    edges.add(g, "unix-socket", "connect", site, *other)
                }
            }
            Read(key) => {
                if let Some(Some(other)) = writers.get(key) {
                    edges.add(g, "file-transfer", "literal-path", *other, site)
                }
            }
            Schema {
                name,
                encode: false,
                ..
            } => {
                if let Some(Some(source)) = schemas.get(name.as_str())
                    && let (Some(sent), Some(expected)) = (
                        keys(source.1, &schemas, 8, &mut 256),
                        keys(site.1, &schemas, 8, &mut 256),
                    )
                    && !expected.is_empty()
                    && sent == expected
                {
                    edges.add(g, "wire-schema", name, *source, site);
                    if let Some(writer) = single(
                        g.endpoints(source.0)
                            .iter()
                            .filter(|e| matches!(e.role, PersistJson)),
                    ) && let Some(reader) = single(
                        g.endpoints(site.0)
                            .iter()
                            .filter(|e| matches!(&e.role,Decode(t) if t==name)),
                    ) {
                        edges.add(
                            g,
                            "file-candidate",
                            name,
                            (source.0, writer),
                            (site.0, reader),
                        );
                    }
                }
            }
            Start { .. } => process(g, artifacts, paths, site, &mut edges),
            _ => {}
        }
    }
    edges
}
