use super::*;
pub(super) fn capture(index: &Index) -> Option<codegraph_semantic_layer::Layout> {
    if !index.skipped().is_empty() {
        return None;
    }
    codegraph_swift_lsp::snapshot::capture(index.graph().ok()?, index.semantic_scope("swift"))
}
