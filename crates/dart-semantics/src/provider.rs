use codegraph_core::graph::{Call, Id, Names, inference::Rules};
use codegraph_core::graph::{Graph, Module, Paths};
use codegraph_frontend::{Analyzer, Observers, Sites};
use tree_sitter::Node;
pub struct Provider;
impl Analyzer for Provider {
    fn identity(&self) -> &'static str {
        "dart-rules"
    }
    fn version(&self) -> &'static str {
        "7"
    }
    fn languages(&self) -> &'static [&'static str] {
        &["dart"]
    }
    fn collect(
        &self,
        module: Module,
        text: &str,
        tree: Node,
        _sites: &Sites,
        hooks: Observers,
    ) -> Module {
        let mut module = module;
        crate::collect(&mut module, text, tree, hooks.interop);
        module
    }
    fn supplement(
        &self,
        module: &mut Module,
        text: &str,
        tree: Node,
        observe: codegraph_frontend::Observer,
    ) {
        crate::scan(module, text, tree, observe, true);
    }
    fn prepare(&self, graph: &mut Graph, paths: &Paths) {
        crate::link(&mut graph.files, &graph.configs);
        crate::libraries::prepare(graph, paths);
    }
    fn resolve(
        &self,
        graph: &Graph,
        from: Id,
        call: &Call,
        names: &Names,
        paths: &Paths,
    ) -> Option<Id> {
        crate::resolve(graph, from, call, names.get(&call.name)?, paths)
    }
    fn rules<'a>(
        &self,
        graph: &'a Graph,
        paths: &'a Paths,
        names: &'a Names,
    ) -> Option<Box<dyn Rules + 'a>> {
        Some(Box::new(crate::flow::DartRules {
            graph,
            apis: crate::external::summaries(graph),
            paths,
            names,
        }))
    }
}
