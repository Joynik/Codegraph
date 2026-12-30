//! Resolve static edges first, then probe individual call sites in the LSP worker.
//! Retry incomplete routes without unresolved edges only after failure.
use super::*;
use codegraph::graph::MatchesTarget;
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
    pub(crate) fn ambiguous(
        &mut self,
        index: &Index,
        base: &Path,
        ws: &workspace::Workspace,
        target: &str,
        args: &Args,
    ) -> Result<bool> {
        if position(target).is_some() {
            return Ok(false);
        }
        let Some(label) = codegraph_languages::query(&ws.1).ambiguity else {
            return Ok(false);
        };
        if !codegraph::graph::ambiguous(index.graph()?, base, &ws.0, &ws.1, args.tests, target) {
            return Ok(false);
        }
        self.suggest(index, args, target);
        self.errors.push(format!(
            "{target}: ambiguous {label} function, specify owner or location"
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
    if strict
        && crate::profiles::policy(lang).rebase
        && !args.safe
        && args.policy(lang) == analysis::Policy::Legacy
    {
        return None;
    }
    let (id, f) = if let Some((file, line, col)) = position(target) {
        let absolute = base.join(file);
        let relative = absolute.strip_prefix(base).ok()?;
        if language(relative) != Some(lang) || !absolute.starts_with(root) {
            return None;
        }
        let i = graph
            .files
            .binary_search_by(|m| m.path.as_path().cmp(relative))
            .ok()?;
        let mut hits = graph.files[i]
            .functions
            .iter()
            .enumerate()
            .filter(|(_, f)| (line, col) == (f.line, f.col));
        let (j, f) = hits.next()?;
        if hits.next().is_some() {
            return None;
        }
        ((i, j), f)
    } else {
        let mut ids = graph.definitions().filter(|(id, f)| {
            let path = &graph.files[id.0].path;
            f.matches_target(path, target)
                && language(path) == Some(lang)
                && base.join(path).starts_with(root)
        });
        let hit = ids.next()?;
        if ids.next().is_some() {
            return None;
        }
        hit
    };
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
    trace(index, id, args, target, report, strict, project)
}

// Git comparisons already know the snapshot-local function ID. Reuse the same
// traversal without scanning definitions or reading a snippet for each change.
pub(super) fn trace(
    index: &Index,
    id: Id,
    args: &Args,
    target: &str,
    mut report: Report,
    strict: bool,
    project: Option<&mut Project>,
) -> Option<Report> {
    let graph = index.graph().ok()?;
    let lang = language(&graph.files[id.0].path)?;
    let f = graph.function(id);
    let before = report.rows.len();
    Traversal {
        graph,
        index,
        args,
        target,
    }
    .walk(&mut report, vec![(id, 0)], strict, project)?;
    follow(&mut report, index, args, target);
    if args.include_possible || codegraph_languages::query(lang).immediate_callbacks {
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
    if strict && crate::profiles::policy(lang).rebase && !args.safe {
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
        seeds: Vec<(Id, u64)>,
        strict: bool,
        mut project: Option<&mut Project>,
    ) -> Option<()> {
        let args = self.args;
        codegraph_query::Traversal {
            outgoing: args.mode == Mode::Callees,
            impact: args.mode == Mode::Impact,
            depth: args.depth,
            tests: args.tests,
            native: args.rust_native.is_some()
                || args
                    .policies
                    .values()
                    .any(|m| *m == analysis::Policy::Native),
            strict,
        }
        .walk(
            self.graph,
            seeds,
            self,
            &mut Sink {
                view: self,
                out,
                seen: HashMap::new(),
                scanned: 0,
            },
            |from, call| {
                project
                    .as_deref_mut()?
                    .probe(self.graph, args.root.as_deref()?, from, call)
            },
        )
    }
}
impl codegraph_query::Policy for Traversal<'_> {
    fn language(&self, path: &Path) -> Option<&'static str> {
        language(path)
    }
    fn destination(&self, call: &Call) -> Option<Id> {
        self.args.destination(call)
    }
    fn semantic(&self, l: &str) -> bool {
        self.args.policy(l) != analysis::Policy::Legacy
    }
    fn allow_incomplete_incoming(&self, path: &Path) -> bool {
        language(path).is_some_and(|l| crate::profiles::policy(l).rebase)
    }
    fn has_bridge(&self, path: &Path) -> bool {
        language(path).is_some_and(codegraph::bridges::backend)
    }
    fn uses_worker(&self, path: &Path) -> bool {
        language(path).is_some_and(codegraph::native::active)
    }
    fn has_native(&self, path: &Path) -> bool {
        language(path).is_some_and(crate::native::known)
    }
}
struct Sink<'a, 'b> {
    view: &'a Traversal<'b>,
    out: &'a mut Report,
    seen: HashMap<u64, Vec<usize>>,
    scanned: usize,
}
impl codegraph_query::Output for Sink<'_, '_> {
    fn incomplete(&mut self) {
        let out = &mut self.out;
        if out.errors.is_empty() {
            out.errors
                .push(format!("{}: incomplete graph traversal", self.view.target));
        }
    }
    fn unresolved(&self, name: &str) -> bool {
        self.view.index.unresolved_registration(name)
    }
    fn incoming(&mut self, id: Id, depth: u64) -> Option<()> {
        let v = self.view;
        self.out
            .bridge_step(v.index, v.graph, id, v.target, v.args, depth)
    }
    fn outgoing(&mut self, id: Id, depth: u64) -> Vec<(usize, usize)> {
        let v = self.view;
        let g = v.graph;
        let module = &g.files[id.0];
        let node = g.function(id);
        let out = &mut self.out;
        let mut bridged = Vec::new();
        for edge in v.index.bridge_edges(&module.path, &node.name, true) {
            if g.containing(&module.path, &edge.caller, edge.frontend.line) == Some(id) {
                out.edge(v.args, v.target, &format!("{}→ipc", depth), edge);
                bridged.push((edge.frontend.line, edge.frontend.column));
            }
        }
        bridged
    }
    fn emit(&mut self, kind: &str, label: &str, site: String, detail: String) -> bool {
        let out = &mut self.out;
        let v = self.view;
        // Store indices only. Verify each candidate so a hash collision never hides a row.
        use std::hash::BuildHasher;
        let matches = |r: &Row| r.site == site && r.kind == kind && r.detail == detail;
        let duplicate = if out.rows.len() < 32 {
            out.rows.iter().any(matches)
        } else {
            let state = self.seen.hasher().clone();
            for (i, r) in out.rows.iter().enumerate().skip(self.scanned) {
                let key = state.hash_one((&r.site, r.kind.as_str(), &r.detail));
                self.seen.entry(key).or_default().push(i);
            }
            self.scanned = out.rows.len();
            let key = state.hash_one((&site, kind, &detail));
            self.seen
                .get(&key)
                .is_some_and(|ids| ids.iter().any(|&i| matches(&out.rows[i])))
        };
        if !duplicate {
            out.add(v.args, v.target, kind, label, site, detail);
        }
        out.omitted == 0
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
        if self.lang == "dart" && !semantic::dart_callable(g, id, Some(call)) {
            return None;
        }
        if let Some(evidence) = &mut self.evidence {
            evidence.probe(g, from, call.line, call.col, id);
        }
        Some(id)
    }
}
