use super::*;
pub use codegraph_bridge_ffi::{Artifact, Endpoint, LIMIT, kind};
use codegraph_bridge_ffi::{Edge, Inputs};
use codegraph_core::graph::Graph;
pub(super) fn observe(m: &mut Module, text: &str, n: tree_sitter::Node, lang: &str) {
    if m.endpoints.len() > LIMIT {
        return;
    }
    let role = match lang {
        #[cfg(feature = "rust")]
        "rust" => codegraph_rust_semantics::endpoints::observe(text, n),
        #[cfg(feature = "swift")]
        "swift" => codegraph_swift_semantics::endpoints::observe(text, n),
        #[cfg(feature = "python")]
        "python" => codegraph_python_semantics::endpoints::observe(text, n),
        #[cfg(feature = "typescript")]
        "typescript" => codegraph_typescript_semantics::endpoints::observe(text, n),
        _ if matches!(n.kind(), "call_expression" | "call") => {
            codegraph_bridge_ffi::collect::call(text, n)
        }
        _ => None,
    };
    if let Some(role) = role {
        let (line, column) = codegraph_syntax::coordinates(text, n);
        m.endpoints.push(Endpoint { line, column, role });
    }
}
struct View<'a>(&'a Graph);
impl Inputs for View<'_> {
    fn count(&self) -> usize {
        self.0.files.len()
    }
    fn path(&self, file: usize) -> &Path {
        &self.0.files[file].path
    }
    fn endpoints(&self, file: usize) -> &[Endpoint] {
        &self.0.files[file].endpoints
    }
    fn config(&self, path: &Path) -> bool {
        self.0.configs.contains_key(path)
    }
    fn installed(&self, i: usize, line: usize, sites: &[(usize, usize)], artifact: usize) -> bool {
        self.0.files[i]
            .functions
            .iter()
            .find(|f| f.line <= line && line <= f.end)
            .is_some_and(|f| {
                f.calls.iter().any(|c| {
                    sites.contains(&(c.line, c.col))
                        && c.to.is_some_and(|id| {
                            id.0 == i && {
                                let installer = self.0.function(id);
                                installer.line <= artifact && artifact <= installer.end
                            }
                        })
                })
            })
    }
}
pub(super) fn link(g: &mut Graph, paths: &HashMap<PathBuf, usize>, artifacts: &[Artifact]) {
    let edges = codegraph_bridge_ffi::link(&View(g), paths, artifacts);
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
