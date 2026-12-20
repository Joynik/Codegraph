//! Composition of project policies, language semantics and graph passes.
pub use codegraph_project::{
    Exclusions, discovery, global_settings, is_test_file, language, skip, source, visit,
    visit_with_apps,
};
pub mod graph;
pub use bridges as tauri;
pub use codegraph_bridge_tauri as bridges;
pub use codegraph_parser as syntax;
pub use syntax::{RustTestScopes, evidence, parse as parse_source};

pub use codegraph_storage::Generation;
pub type Index = codegraph_storage::Index<graph::Graph>;
impl codegraph_storage::Backend for graph::Graph {
    fn link(&mut self) {
        Self::link(self)
    }
    fn into_files(self) -> Vec<graph::Module> {
        Self::into_files(self)
    }
    fn resources(lang: &str) -> bool {
        graph::resources::supports(lang)
    }
    fn extract(
        path: &std::path::Path,
        text: &str,
        tree: tree_sitter::Node,
        sites: &std::collections::BTreeSet<(usize, usize)>,
        recovery: Option<syntax::Recovery>,
    ) -> graph::Module {
        graph::extract(path, text, tree, sites, recovery)
    }
}
