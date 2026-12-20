use super::*;
use Role::*;
type Site<'a> = (usize, &'a Endpoint);

#[derive(Default)]
struct Edges {
    rows: std::collections::BTreeSet<Edge>,
    counts: HashMap<usize, usize>,
}
#[derive(PartialEq, Eq, Ord, PartialOrd)]
struct Edge {
    file: usize,
    line: usize,
    column: usize,
    kind: String,
    symbol: String,
    detail: String,
}
impl Edges {
    fn add(&mut self, g: &Graph, kind: &str, symbol: &str, from: Site, to: Site) {
        if language(&g.files[from.0].path) == language(&g.files[to.0].path) {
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
            detail: format!(
                "{}:{}:{}",
                g.files[to.0].path.display(),
                to.1.line,
                to.1.column
            ),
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
    g: &Graph,
    artifacts: &[Artifact],
    paths: &HashMap<PathBuf, usize>,
    from: Site,
    edges: &mut Edges,
) {
    let (i, e) = from;
    let Start { target, .. } = &e.role else {
        return;
    };
    let file = &g.files[i];
    let group = match target {
        Target::Script(path) => {
            let root = file
                .path
                .ancestors()
                .skip(1)
                .find(|p| g.configs.contains_key(&p.join("Cargo.toml")))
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
            let function = file
                .functions
                .iter()
                .find(|f| f.line <= e.line && e.line <= f.end);
            let mut matches = artifacts.iter().filter(|a| {
                a.file == i
                    && match target {
                        Target::Compiled => a.kind == "launches" && a.line == e.line,
                        Target::Bundle(sites) => {
                            a.kind == "embeds"
                                && function.is_some_and(|f| {
                                    f.calls.iter().any(|c| {
                                        sites.contains(&(c.line, c.col))
                                            && c.to.is_some_and(|id| {
                                                id.0 == i && {
                                                    let installer = g.function(id);
                                                    installer.line <= a.line
                                                        && a.line <= installer.end
                                                }
                                            })
                                    })
                                })
                        }
                        _ => false,
                    }
            });
            let Some(build) = matches.next() else { return };
            if matches.next().is_some() {
                return;
            }
            let Some(entry) = single(build.inputs.iter().flat_map(|&j| {
                g.files[j]
                    .endpoints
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
fn endpoints(g: &Graph, from: Site, group: &[usize], edges: &mut Edges) {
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
        for p in &g.files[j].endpoints {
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
pub(in crate::graph) fn link(
    g: &mut Graph,
    paths: &HashMap<PathBuf, usize>,
    artifacts: &[Artifact],
) {
    let mut exports = HashMap::new();
    let mut listeners = HashMap::new();
    let mut writers = HashMap::new();
    let mut schemas = Schemas::new();
    let mut edges = Edges::default();
    let sites = || {
        g.files
            .iter()
            .enumerate()
            .flat_map(|(i, m)| m.endpoints.iter().map(move |e| (i, e)))
    };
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
                        g.files[source.0]
                            .endpoints
                            .iter()
                            .filter(|e| matches!(e.role, PersistJson)),
                    ) && let Some(reader) = single(
                        g.files[site.0]
                            .endpoints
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
    for (i, n) in edges.counts {
        if n > LIMIT * 4 {
            g.files[i].links_incomplete = true;
        }
    }
    for m in &mut g.files {
        m.relations.retain(|r| !kind(&r.kind))
    }
    for Edge {
        file: i,
        line,
        column,
        kind,
        symbol,
        detail,
    } in edges.rows
    {
        g.files[i].relations.push(Relation {
            line,
            column,
            kind,
            symbol,
            detail,
        });
    }
}
