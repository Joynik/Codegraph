use codegraph_core::graph::{Graph, Module, Paths};
use codegraph_frontend::{Analyzer, Observers, Sites};
use tree_sitter::Node;
pub struct Provider;
impl Analyzer for Provider {
    fn identity(&self) -> &'static str {
        env!("CARGO_PKG_NAME")
    }
    fn version(&self) -> &'static str {
        env!("CARGO_PKG_VERSION")
    }
    fn languages(&self) -> &'static [&'static str] {
        &crate::LANGUAGES
    }
    fn collect(
        &self,
        module: Module,
        text: &str,
        tree: Node,
        _sites: &Sites,
        _hooks: Observers,
    ) -> Module {
        let mut module = module;
        crate::collect(&mut module, text, tree);
        module
    }
    fn prepare(&self, graph: &mut Graph, paths: &Paths) {
        crate::link(&mut graph.files, paths);
        crate::dom::link(graph, paths);
    }
}
