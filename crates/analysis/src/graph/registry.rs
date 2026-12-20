use super::*;
use codegraph_core::graph::Graph;
use inference::Rules;
pub struct Registry;
impl Pipeline for Registry {
    type Artifacts = Vec<interop::Artifact>;
    fn prepare(graph: &mut Graph, paths: &Paths) -> Self::Artifacts {
        dart::link(&mut graph.files, &graph.configs);
        for m in &mut graph.files {
            m.links_incomplete = m.endpoints.len() > interop::LIMIT;
        }
        resources::link(&mut graph.files, paths);
        resources::dom::link(graph, paths);
        let mut table = modules::Modules::default();
        rust::package::register(graph, paths, &mut table);
        graph.modules = table;
        graph.dispatch = rust::dispatch(graph, paths);
        graph.targets = targets::link(graph);
        let (units, artifacts) = compilation::link(graph, paths);
        graph.targets.units = units;

        artifacts
    }
    fn finish(graph: &mut Graph, paths: &Paths, artifacts: Self::Artifacts) {
        interop::link(graph, paths, &artifacts);
    }
    fn resolve(graph: &Graph, from: Id, call: &Call, names: &Names, paths: &Paths) -> Option<Id> {
        match language(&graph.files[from.0].path)? {
            "python" => graph.resolve_python(from, call, names, paths),
            "rust" => graph.resolve_rust(from, call, names, paths),
            "dart" => dart::resolve(graph, from, call, names.get(&call.name)?, paths),
            "swift" => swift::resolve(graph, from, call, names.get(&call.name)?),
            "typescript" => graph.resolve_script(from, call, names, paths),
            _ => None,
        }
    }
    fn invoked(graph: &Graph, file: usize, outer: &Call, paths: &Paths) -> Option<bool> {
        graph.invoked(file, outer, paths)
    }
    fn rules<'a>(
        graph: &'a Graph,
        path: &std::path::Path,
        paths: &'a HashMap<PathBuf, usize>,
        names: &'a HashMap<String, Vec<Id>>,
    ) -> Option<Box<dyn Rules + 'a>> {
        let rules: Box<dyn Rules + 'a> = match language(path)? {
            "dart" => Box::new(dart::flow::DartRules {
                graph,
                paths,
                names,
            }),
            "swift" => Box::new(swift::flow::SwiftRules { graph, names }),
            "typescript" => Box::new(typescript::ScriptRules {
                graph,
                paths,
                names,
            }),
            "python" => Box::new(python::PythonRules {
                graph,
                paths,
                names,
            }),
            "rust" => Box::new(rust::RustRules { graph, paths }),
            _ => return None,
        };
        Some(rules)
    }
}
