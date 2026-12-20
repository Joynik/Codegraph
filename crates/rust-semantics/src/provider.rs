use crate::RustLookup;
use codegraph_core::graph::{Call, Id, Names, inference::Rules};
use codegraph_core::graph::{Graph, Module, Paths};
use codegraph_frontend::{Analyzer, Observers, Sites};
use tree_sitter::Node;
pub struct Provider;
impl Analyzer for Provider {
    fn contract(&self, g: &Graph, target: &str) -> Option<(std::path::PathBuf, usize, usize)> {
        crate::contract(g, target)
    }
    fn dispatch_kind(&self, kind: &str) -> Option<bool> {
        crate::dispatch_kind(kind)
    }
    fn ambiguous(
        &self,
        g: &Graph,
        base: &std::path::Path,
        root: &std::path::Path,
        tests: bool,
        matches: &dyn Fn(&std::path::Path, &codegraph_core::graph::Function) -> bool,
    ) -> bool {
        crate::ambiguous(g, base, root, tests, matches)
    }

    fn identity(&self) -> &'static str {
        env!("CARGO_PKG_NAME")
    }
    fn version(&self) -> &'static str {
        env!("CARGO_PKG_VERSION")
    }
    fn languages(&self) -> &'static [&'static str] {
        &["rust"]
    }
    fn supplement(
        &self,
        module: &mut Module,
        text: &str,
        tree: Node,
        observe: codegraph_frontend::Observer,
    ) {
        crate::scan::supplement(module, text, tree, observe);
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
    fn prepare(&self, graph: &mut Graph, paths: &Paths) {
        let mut table = codegraph_core::graph::modules::Modules::default();
        crate::package::register(graph, paths, &mut table);
        graph.modules = table;
        graph.dispatch = crate::dispatch(graph, paths);
    }
    fn resolve(
        &self,
        graph: &Graph,
        from: Id,
        call: &Call,
        names: &Names,
        paths: &Paths,
    ) -> Option<Id> {
        graph.resolve_rust(from, call, names, paths)
    }
    fn rules<'a>(
        &self,
        graph: &'a Graph,
        paths: &'a Paths,
        _names: &'a Names,
    ) -> Option<Box<dyn Rules + 'a>> {
        Some(Box::new(crate::RustRules { graph, paths }))
    }
}
