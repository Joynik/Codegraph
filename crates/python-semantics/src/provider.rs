use crate::PythonLookup;
use codegraph_core::graph::{Call, Id, Names, inference::Rules};
use codegraph_core::graph::{Graph, Module, Paths};
use codegraph_frontend::{Analyzer, Observers, Sites};
use tree_sitter::Node;
pub struct Provider;
impl Analyzer for Provider {
    fn flow(&self) -> Option<codegraph_frontend::FlowReporter> {
        Some(crate::effects::flow)
    }

    fn identity(&self) -> &'static str {
        env!("CARGO_PKG_NAME")
    }
    fn version(&self) -> &'static str {
        concat!(env!("CARGO_PKG_VERSION"), "-lexical2")
    }
    fn languages(&self) -> &'static [&'static str] {
        &["python"]
    }
    fn collect(
        &self,
        module: Module,
        text: &str,
        tree: Node,
        sites: &Sites,
        hooks: Observers,
    ) -> Module {
        crate::scan::collect(module, text, tree, sites, hooks.interop)
    }
    fn resolve(
        &self,
        graph: &Graph,
        from: Id,
        call: &Call,
        names: &Names,
        paths: &Paths,
    ) -> Option<Id> {
        graph.resolve_python(from, call, names, paths)
    }
    fn rules<'a>(
        &self,
        graph: &'a Graph,
        paths: &'a Paths,
        names: &'a Names,
    ) -> Option<Box<dyn Rules + 'a>> {
        Some(Box::new(crate::PythonRules {
            graph,
            paths,
            names,
        }))
    }
    fn invoked(&self, graph: &Graph, file: usize, outer: &Call, paths: &Paths) -> Option<bool> {
        graph.invoked(file, outer, paths)
    }
}
