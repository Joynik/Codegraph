//! Resolve a whole target locally only when the traversed edges are unambiguous.
//! Partial routes are discarded before handing the original target to LSP.
use super::*;
use codegraph::graph::{Graph, Id};

pub fn indexed(
    index: &Index,
    base: &Path,
    workspace: &workspace::Workspace,
    target: &str,
    args: &Args,
) -> Option<Report> {
    if !matches!(args.mode, Mode::Callers | Mode::Callees | Mode::Impact)
        || position(target).is_some()
    {
        return None;
    }
    let graph = index.graph().ok()?;
    let (root, lang) = workspace;
    let mut ids = graph.definitions().filter(|(id, f)| {
        let path = &graph.files[id.0].path;
        (f.name == target || f.label() == target)
            && language(path) == Some(lang)
            && base.join(path).starts_with(root)
    });
    let (id, f) = ids.next()?;
    if ids.next().is_some() {
        return None;
    }
    let mut report = Report::default();
    let module = &graph.files[id.0];
    if args.mode == Mode::Impact {
        let source = fs::read_to_string(base.join(&module.path)).ok()?;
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
            format!("{}:{}:{}", module.path.display(), f.line, f.col),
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
    .walk(&mut report, vec![(id, 0)], true)?;
    if args.include_possible && args.mode != Mode::Callees {
        for (caller, func) in graph.definitions() {
            for call in func.calls.iter().filter(|c| c.callback && c.to == Some(id)) {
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
                    "callback?graph",
                    &func.label(),
                    site,
                    format!("passes {}", f.label()),
                );
            }
        }
    }
    if report.rows.len() == before && report.omitted == 0 && report.tests.is_empty() {
        return None;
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
        .walk(report, seeds, false);
    }
}

struct Traversal<'a> {
    graph: &'a Graph,
    index: &'a Index,
    args: &'a Args,
    target: &'a str,
}
impl Traversal<'_> {
    fn uncertain(&self, id: Id) -> bool {
        let g = self.graph;
        let f = g.function(id);
        let lang = language(&g.files[id.0].path);
        g.files.iter().any(|m| {
            if language(&m.path) != lang {
                return false;
            }
            let other_use = m.indirect.binary_search(&f.name).is_ok();
            (other_use && (m.incomplete || self.args.mode == Mode::Impact))
                || m.functions.iter().any(|other| {
                    other
                        .calls
                        .iter()
                        .any(|c| !c.callback && c.name == f.name && c.to.is_none())
                })
        })
    }
    fn walk(&self, out: &mut Report, mut seeds: Vec<(Id, u64)>, strict: bool) -> Option<()> {
        let g = self.graph;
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
                continue;
            }
            if module.incomplete || (strict && !outgoing && self.uncertain(id)) {
                return None;
            }
            if !outgoing && strict {
                for next in out.bridge_step(self.index, g, id, self.target, self.args, d + 1)? {
                    if seen.insert(next) {
                        queue.push_back((next, d + 1))
                    }
                }
            }
            let edges: Vec<_> = if outgoing {
                node.calls
                    .iter()
                    .filter(|call| !call.callback)
                    .map(|call| call.to.map(|to| (to, call)))
                    .collect::<Option<Vec<_>>>()?
            } else {
                g.incoming(id).collect()
            };
            for (next, call) in edges {
                let child = g.function(next);
                let source = if outgoing { id } else { next };
                let src = &g.files[source.0];
                if src.incomplete && !strict {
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
                let kind = format!("{}{}graph", d + 1, if outgoing { "→" } else { "←" });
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
