//! Resolve static edges first, then probe individual call sites in the LSP worker.
//! Retry incomplete routes without unresolved edges only after failure.
use super::*;
use codegraph::graph::{Call, Graph, Id};

pub fn indexed(
    index: &Index,
    base: &Path,
    workspace: &workspace::Workspace,
    target: &str,
    args: &Args,
    project: Option<&mut Project>,
) -> Option<Report> {
    route(index, base, workspace, target, args, project, true)
}

impl Report {
    // A name alone cannot tell a live server which exact declaration the user
    // intended. Offer locations before paying for a workspace startup.
    pub(crate) fn ambiguous_rust(
        &mut self,
        index: &Index,
        base: &Path,
        root: &Path,
        target: &str,
        args: &Args,
    ) -> Result<bool> {
        if position(target).is_some() {
            return Ok(false);
        }
        let g = index.graph()?;
        let matches = g
            .definitions()
            .filter(|(id, f)| {
                let m = &g.files[id.0];
                !m.incomplete
                    && (args.tests || !f.test)
                    && language(&m.path) == Some("rust")
                    && f.matches_target(&m.path, target)
                    && base.join(&m.path).starts_with(root)
            })
            .take(2)
            .count();
        if matches < 2 {
            return Ok(false);
        }
        self.suggest(index, args, target);
        self.errors.push(format!(
            "{target}: ambiguous Rust function, specify owner or location"
        ));
        Ok(true)
    }

    // Merge only new static sites. Preserve the original LSP error and never cache a partial tree.
    pub(crate) fn recover(
        &mut self,
        index: &Index,
        base: &Path,
        ws: &workspace::Workspace,
        target: &str,
        args: &Args,
    ) -> bool {
        let Some(mut extra) = route(index, base, ws, target, args, None, false) else {
            return false;
        };
        if extra.rows.is_empty() && extra.tests.is_empty() && extra.omitted == 0 {
            return false;
        }
        extra.rows.retain(|row| {
            !self.rows.iter().any(|r| {
                r.target == target
                    && r.site == row.site
                    && r.kind.trim_end_matches("graph").trim_end_matches("lsp")
                        == row.kind.trim_end_matches("graph")
            })
        });
        for (key, count) in &mut extra.tests {
            *count = (*count).max(self.tests.get(key).copied().unwrap_or_default());
        }
        self.merge(extra, Path::new(""));
        true
    }
}

pub(super) fn route(
    index: &Index,
    base: &Path,
    workspace: &workspace::Workspace,
    target: &str,
    args: &Args,
    mut project: Option<&mut Project>,
    strict: bool,
) -> Option<Report> {
    if !matches!(args.mode, Mode::Callers | Mode::Callees | Mode::Impact)
        || strict
            && position(target).is_some()
            && args.policy(&workspace.1) == analysis::Policy::Legacy
    {
        return None;
    }
    let graph = index.graph().ok()?;
    let (root, lang) = workspace;
    if strict && lang == "swift" && !args.safe && args.policy(lang) == analysis::Policy::Legacy {
        return None;
    }
    let mut ids = graph.definitions().filter(|(id, f)| {
        let path = &graph.files[id.0].path;
        let matched = if let Some((file, line, col)) = position(target) {
            base.join(file) == base.join(path) && (line, col) == (f.line, f.col)
        } else {
            f.matches_target(path, target)
        };
        matched && language(path) == Some(lang) && base.join(path).starts_with(root)
    });
    let (id, f) = ids.next()?;
    if ids.next().is_some() {
        return None;
    }
    let mut report = Report::default();
    let module = &graph.files[id.0];
    if args.mode == Mode::Impact {
        let path = base.join(&module.path);
        let relative = if let Some(p) = project.as_deref_mut() {
            p.open(&path).ok()?;
            path.strip_prefix(&p.root).ok()?
        } else {
            &module.path
        };
        let source = codegraph::source::read(base, &path).ok()?;
        let snippet = source
            .lines()
            .nth(f.line - 1)?
            .trim()
            .chars()
            .take(140)
            .collect();
        report.add(
            args,
            target,
            "def",
            &f.name,
            format!("{}:{}:{}", relative.display(), f.line, f.col),
            snippet,
        );
    }
    let before = report.rows.len();
    Traversal {
        graph,
        index,
        args,
        target,
    }
    .walk(&mut report, vec![(id, 0)], strict, project)?;
    follow(&mut report, index, args, target);
    if args.include_possible || lang == "python" {
        let outgoing = args.mode == Mode::Callees;
        let mut emit = |caller: Id, call: &Call, to: Id| {
            let func = graph.function(caller);
            let via = func.immediate_via(call);
            if via.is_none() && !args.include_possible {
                return;
            }
            let f = graph.function(to);
            let site = format!(
                "{}{}:{}:{}",
                if func.test { "[test] " } else { "" },
                graph.files[caller.0].path.display(),
                call.line,
                call.col
            );
            report.add(
                args,
                target,
                if via.is_some() {
                    "via-lambda?graph"
                } else {
                    "callback?graph"
                },
                &if outgoing { f.label() } else { func.label() },
                site,
                if let Some(name) = via {
                    format!("via {name} → lambda → {}", f.label())
                } else if call.forwarded_call() {
                    format!("may call {} via {}", f.label(), call.name)
                } else if call.lambda_body {
                    format!("lambda calls {}", f.label())
                } else {
                    format!("passes {}", f.label())
                },
            );
        };
        if outgoing {
            for call in f.calls.iter().filter(|c| c.callback) {
                if let Some(to) = call.to {
                    emit(id, call, to);
                }
            }
        } else {
            for (caller, call) in graph.callbacks_to(id) {
                emit(caller, call, id);
            }
        }
    }
    // A completed saved traversal can legitimately have no edges.
    if strict && report.rows.len() == before && report.omitted == 0 && report.tests.is_empty() {
        return None;
    }
    if strict && lang == "swift" && !args.safe {
        report.errors.push(format!(
            "{target}: Swift index coverage unverified; results may be incomplete"
        ));
    }
    Some(report)
}

// Finish the primary language first so a deep frontend branch cannot consume
// the budget reserved for nearer LSP relationships.
pub(super) fn follow(report: &mut Report, index: &Index, args: &Args, target: &str) {
    if report.omitted > 0 || !report.rows.iter().any(|r| r.kind.ends_with("ipc")) {
        return;
    }
    let Ok(graph) = index.graph() else { return };
    let seeds = report.bridge_sources(index, graph, args.depth);
    if !seeds.is_empty() {
        let _ = Traversal {
            graph,
            index,
            args,
            target,
        }
        .walk(report, seeds, false, None);
    }
}

struct Traversal<'a> {
    graph: &'a Graph,
    index: &'a Index,
    args: &'a Args,
    target: &'a str,
}
impl Traversal<'_> {
    fn walk(
        &self,
        out: &mut Report,
        mut seeds: Vec<(Id, u64)>,
        strict: bool,
        mut project: Option<&mut Project>,
    ) -> Option<()> {
        let g = self.graph;
        let destination = |call: &Call| self.args.destination(call);
        let mut remaining = 12usize;
        let mut resolve = |from: Id, call: &Call| {
            if let Some(to) = destination(call) {
                return Some(to);
            }
            remaining = remaining.checked_sub(1)?;
            project
                .as_deref_mut()?
                .probe(g, self.args.root.as_deref()?, from, call)
        };
        let outgoing = self.args.mode == Mode::Callees;
        seeds.sort_by_key(|(_, depth)| *depth);
        let mut seen = HashSet::new();
        let mut queue = VecDeque::new();
        seeds.retain(|(id, _)| seen.insert(*id));
        seeds.reverse();
        while !queue.is_empty() || !seeds.is_empty() {
            let (id, d) = if seeds
                .last()
                .is_some_and(|(_, d)| queue.front().is_none_or(|(_, depth)| d <= depth))
            {
                seeds.pop()?
            } else {
                queue.pop_front()?
            };
            let node = g.function(id);
            let module = &g.files[id.0];
            if module.incomplete && !strict {
                if out.errors.is_empty() {
                    out.errors
                        .push(format!("{}: incomplete graph traversal", self.target));
                }
                // Incoming Swift sites belong to the caller. A parse error elsewhere
                // in the destination file does not invalidate those caller locations.
                if outgoing || language(&module.path) != Some("swift") {
                    continue;
                }
            } else if module.incomplete {
                return None;
            }
            if !outgoing && (strict || language(&module.path) == Some("rust")) {
                let bridge = out.bridge_step(self.index, g, id, self.target, self.args, d + 1);
                if strict {
                    bridge?;
                }
                if strict
                    && self.args.mode == Mode::Impact
                    && self.index.unresolved_registration(&node.name)
                {
                    return None;
                }
            }
            let mut edges = Vec::new();
            if outgoing {
                // A verified invocation replaces the unresolved frontend API
                // call. Follow the destination separately without probing it
                // through the caller language server.
                let mut bridged = Vec::new();
                for edge in &self.index.edges {
                    if edge.frontend.file == module.path
                        && edge.caller == node.name
                        && g.containing(&module.path, &edge.caller, edge.frontend.line) == Some(id)
                    {
                        out.edge(self.args, self.target, &format!("{}→ipc", d + 1), edge);
                        bridged.push((edge.frontend.line, edge.frontend.column));
                    }
                }
                for call in node.calls.iter().filter(|c| !c.callback) {
                    if bridged.contains(&(call.line, call.col)) {
                        continue;
                    }
                    if let Some(to) = resolve(id, call) {
                        edges.push((to, call));
                    } else if strict {
                        return None;
                    }
                }
            } else {
                let lang = language(&module.path);
                if strict
                    && g.indirect_files(&node.name).any(|m| {
                        language(&m.path) == lang
                            && (m.incomplete || self.args.mode == Mode::Impact)
                    })
                {
                    return None;
                }
                for (from, call) in g.candidates(id) {
                    let candidate = strict
                        && destination(call).is_none()
                        && language(&g.files[from.0].path) == lang;
                    if destination(call) == Some(id) || (candidate && resolve(from, call)? == id) {
                        edges.push((from, call));
                    }
                }
            }
            for (next, call) in edges {
                let child = g.function(next);
                let source = if outgoing { id } else { next };
                let src = &g.files[source.0];
                if src.incomplete && !strict {
                    if out.errors.is_empty() {
                        out.errors
                            .push(format!("{}: incomplete graph traversal", self.target));
                    }
                    continue;
                }
                if src.incomplete {
                    return None;
                }
                let site = format!(
                    "{}{}:{}:{}",
                    if g.function(source).test {
                        "[test] "
                    } else {
                        ""
                    },
                    src.path.display(),
                    call.line,
                    call.col
                );
                let fresh = seen.insert(next);
                let mark = if next == id {
                    " recursive"
                } else if !fresh {
                    " shared"
                } else if d + 1 == self.args.depth {
                    " depth-limit"
                } else {
                    ""
                };
                let relation = if call.render { "renders" } else { "calls" };
                let detail = if outgoing {
                    format!("from {}{mark}", node.label())
                } else {
                    format!("{relation} {}{mark}", node.label())
                };
                let provenance = if destination(call).is_some()
                    && !(call.confirmed
                        && language(&src.path)
                            .is_some_and(|l| self.args.policy(l) != analysis::Policy::Legacy))
                {
                    "graph"
                } else if self.args.rust_native.is_some() && language(&src.path) == Some("rust") {
                    "nativegraph"
                } else {
                    "lspgraph"
                };
                let kind = format!("{}{}{provenance}", d + 1, if outgoing { "→" } else { "←" });
                if !out
                    .rows
                    .iter()
                    .any(|r| r.site == site && r.kind == kind && r.detail == detail)
                {
                    out.add(self.args, self.target, &kind, &child.label(), site, detail);
                }
                if out.omitted > 0 {
                    return Some(());
                }
                if fresh && d + 1 < self.args.depth && (!child.test || self.args.tests || outgoing)
                {
                    queue.push_back((next, d + 1));
                }
            }
        }
        Some(())
    }
}

impl Project {
    // Match a unique definition by file and exact Unicode position. Never infer
    // dispatch from a shared method name or from an enclosing source range.
    pub(super) fn probe(&mut self, g: &Graph, base: &Path, from: Id, call: &Call) -> Option<Id> {
        let caps = &self.server.caps["definitionProvider"];
        if !(caps == true || caps.is_object()) {
            return None;
        }
        let src = &g.files[from.0];
        if src.incomplete {
            return None;
        }
        let uri = self.open(&base.join(&src.path)).ok()?;
        let line = self
            .source(&uri)
            .ok()?
            .lines()
            .nth(call.line.checked_sub(1)?)?;
        let pos = json!({"line":call.line-1,"character":utf16(line,call.col).ok()?});
        let reply = self
            .edge_request("textDocument/definition", location(&uri, &pos), true)
            .ok()?;
        let def = match reply.as_array().map(Vec::as_slice) {
            Some([one]) => one,
            Some(_) => return None,
            None => &reply,
        };
        let (uri, pos) = definition_site(def);
        let uri = uri.as_str()?;
        let file = Url::parse(uri).ok()?.to_file_path().ok()?;
        if !file.starts_with(&self.root) || language(&file) != Some(&self.lang) {
            return None;
        }
        let path = file.strip_prefix(base).ok()?;
        let line = usize::try_from(pos["line"].as_u64()?).ok()?;
        let ch = usize::try_from(pos["character"].as_u64()?).ok()?;
        let hits = g.definitions().filter(|(id, f)| {
            let m = &g.files[id.0];
            m.path == path && !m.incomplete && f.line.checked_sub(1) == Some(line)
        });
        let source = self.source(uri).ok()?.lines().nth(line)?;
        let mut exact = hits.filter(|(_, f)| utf16(source, f.col).ok() == Some(ch));
        let (id, f) = exact.next()?;
        if exact.next().is_some() || (self.evidence.is_none() && f.name != call.name) {
            return None;
        }
        if let Some(evidence) = &mut self.evidence {
            evidence.probe(g, from, call.line, call.col, id);
        }
        Some(id)
    }
}

use codegraph::graph::TargetMatch;
