use super::*;
use codegraph_semantic_layer::{File, Layout};
use std::collections::BTreeMap;
pub(super) fn capture(index: &Index) -> Option<Layout> {
    if !index.skipped().is_empty() {
        return None;
    }
    let mut files = BTreeMap::new();
    for module in &index.graph().ok()?.files {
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
    Some(Layout {
        scope: index.semantic_scope("swift"),
        files,
    })
}
