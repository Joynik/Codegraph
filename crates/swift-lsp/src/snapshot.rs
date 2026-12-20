use codegraph_project::language;
use codegraph_semantic_layer::{File, Layout};
use std::collections::BTreeMap;
pub fn capture(graph: &codegraph_core::graph::Graph, scope: u64) -> Option<Layout> {
    let mut files = BTreeMap::new();
    for module in &graph.files {
        if language(&module.path) != Some("swift") {
            continue;
        }
        let (raw, syntax) = module.fingerprints?;
        let positions = module
            .functions
            .iter()
            .flat_map(|f| {
                std::iter::once((f.line, f.col)).chain(f.calls.iter().map(|c| (c.line, c.col)))
            })
            .collect();
        files.insert(
            module.path.clone(),
            File {
                raw,
                syntax,
                positions,
            },
        );
    }
    Some(Layout { scope, files })
}
