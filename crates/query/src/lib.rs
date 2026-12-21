//! Read-only graph traversal with caller-supplied policy, optional probes and output.
use codegraph_core::graph::{Call, Graph, Id};
use std::{
    collections::{HashSet, VecDeque},
    path::Path,
};
pub trait Policy {
    fn uses_worker(&self, _path: &Path) -> bool {
        false
    }
    fn language(&self, path: &Path) -> Option<&'static str>;
    fn destination(&self, call: &Call) -> Option<Id>;
    fn semantic(&self, language: &str) -> bool;
    fn allow_incomplete_incoming(&self, path: &Path) -> bool;
    fn has_bridge(&self, path: &Path) -> bool;
    fn has_native(&self, path: &Path) -> bool;
}
pub trait Output {
    fn incomplete(&mut self);
    fn incoming(&mut self, id: Id, depth: u64) -> Option<()>;
    fn outgoing(&mut self, id: Id, depth: u64) -> Vec<(usize, usize)>;
    fn unresolved(&self, name: &str) -> bool;
    fn emit(&mut self, kind: &str, label: &str, site: String, detail: String) -> bool;
}
pub struct Traversal {
    pub outgoing: bool,
    pub impact: bool,
    pub depth: u64,
    pub tests: bool,
    pub native: bool,
    pub strict: bool,
}
impl Traversal {
    pub fn walk(
        &self,
        g: &Graph,
        mut seeds: Vec<(Id, u64)>,
        policy: &impl Policy,
        output: &mut impl Output,
        mut probe: impl FnMut(Id, &Call) -> Option<Id>,
    ) -> Option<()> {
        let strict = self.strict;
        let destination = |c: &Call| policy.destination(c);
        let mut remaining = 12usize;
        let mut resolve = |from: Id, c: &Call| {
            if let Some(id) = destination(c) {
                return Some(id);
            }
            remaining = remaining.checked_sub(1)?;
            probe(from, c)
        };
        let outgoing = self.outgoing;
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
            if module.links_incomplete {
                if strict {
                    return None;
                }
                output.incomplete();
            }
            if module.incomplete && !strict {
                output.incomplete();
                // Incoming Swift sites belong to the caller. A parse error elsewhere
                // in the destination file does not invalidate those caller locations.
                if outgoing || !policy.allow_incomplete_incoming(&module.path) {
                    continue;
                }
            } else if module.incomplete {
                return None;
            }
            if !outgoing && (strict || policy.has_bridge(&module.path)) {
                let bridge = output.incoming(id, d + 1);
                if strict {
                    bridge?;
                }
                if strict && self.impact && output.unresolved(&node.name) {
                    return None;
                }
            }
            let mut edges = Vec::new();
            if outgoing {
                // A verified invocation replaces the unresolved frontend API
                // call. Follow the destination separately without probing it
                // through the caller language server.
                let bridged = output.outgoing(id, d + 1);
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
                let lang = policy.language(&module.path);
                if strict
                    && g.indirect_files(&node.name)
                        .any(|m| policy.language(&m.path) == lang && (m.incomplete || self.impact))
                {
                    return None;
                }
                for (from, call) in g.candidates(id) {
                    let candidate = strict
                        && destination(call).is_none()
                        && policy.language(&g.files[from.0].path) == lang;
                    if destination(call) == Some(id) || (candidate && resolve(from, call)? == id) {
                        edges.push((from, call));
                    }
                }
            }
            for (next, call) in edges {
                let child = g.function(next);
                let source = if outgoing { id } else { next };
                let src = &g.files[source.0];
                if src.links_incomplete {
                    if strict {
                        return None;
                    }
                    output.incomplete();
                }
                if src.incomplete && !strict {
                    output.incomplete();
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
                } else if d + 1 == self.depth {
                    " depth-limit"
                } else {
                    ""
                };
                let relation = if call.render { "renders" } else { "calls" };
                let conditional =
                    src.conditional_sites.contains(&(call.line, call.col)) && !call.confirmed;
                let detail = if outgoing && conditional {
                    // Different destinations may have both a shared call site and
                    // the same label. Keep definition identity in every output mode.
                    format!(
                        "from {} to {}:{}:{}{mark}",
                        node.label(),
                        g.files[next.0].path.display(),
                        child.line,
                        child.col
                    )
                } else if outgoing {
                    format!("from {}{mark}", node.label())
                } else {
                    format!("{relation} {}{mark}", node.label())
                };
                let provenance = if conditional {
                    "conditional?nativegraph"
                } else if policy.uses_worker(&src.path) {
                    "nativegraph"
                } else if destination(call).is_some()
                    && !(call.confirmed
                        && policy
                            .language(&src.path)
                            .is_some_and(|l| policy.semantic(l)))
                {
                    "graph"
                } else if self.native && policy.has_native(&src.path) {
                    "nativegraph"
                } else {
                    "lspgraph"
                };
                let kind = format!("{}{}{provenance}", d + 1, if outgoing { "→" } else { "←" });
                if !output.emit(&kind, &child.label(), site, detail) {
                    return Some(());
                }

                if fresh && d + 1 < self.depth && (!child.test || self.tests || outgoing) {
                    queue.push_back((next, d + 1));
                }
            }
        }
        Some(())
    }
}
