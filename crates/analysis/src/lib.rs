//! Composition of project policies, language semantics and graph passes.
pub use codegraph_project::{
    Exclusions, discovery, global_settings, is_test_file, language, skip, source, visit,
    visit_with_apps,
};
pub mod graph;
pub use bridges as tauri;
pub mod bridges;
pub use codegraph_parser as syntax;
pub use syntax::{TestScopes, evidence, parse as parse_source};

pub use codegraph_storage::Generation;
pub use codegraph_storage::native;
pub type Index = codegraph_storage::Index<graph::Graph>;
impl codegraph_storage::Backend for graph::Graph {
    fn analyzer_versions() -> Vec<(&'static str, &'static str)> {
        graph::registry::versions()
    }
    fn bridge_versions() -> Vec<(u16, u16)> {
        bridges::versions()
    }
    fn collect_bridge(
        path: &std::path::Path,
        text: &str,
        tree: tree_sitter::Node,
        facts: &mut Vec<bridges::Fact>,
    ) {
        bridges::extract(path, text, tree, facts)
    }
    #[cfg(all(feature = "rust", feature = "typescript"))]
    fn bridge_config(
        root: &std::path::Path,
        file: &std::path::Path,
        info: &graph::config::ConfigFile,
        facts: &mut Vec<bridges::Fact>,
    ) {
        codegraph_bridge_tauri::config(
            file,
            info.package
                .as_ref()
                .map(|p| (p.name.as_str(), p.direct_packages.as_slice())),
            || source::read(root, &root.join(file)).ok(),
            facts,
        )
    }
    fn link_bridges(
        facts: &[bridges::Fact],
        apps: &std::collections::BTreeSet<std::path::PathBuf>,
    ) -> Vec<bridges::Link> {
        bridges::link(facts, apps)
    }
    #[cfg(feature = "dart")]
    fn manifest_stamp(root: &std::path::Path, file: &std::path::Path, stamp: u64) -> u64 {
        codegraph_dart_semantics::external::manifest_stamp(root, file, stamp)
    }
    #[cfg(feature = "dart")]
    fn has_dependency_cache(module: &codegraph_core::graph::Module) -> bool {
        codegraph_dart_semantics::external::has_cache(module)
    }
    #[cfg(feature = "dart")]
    fn dependencies(
        root: &std::path::Path,
        graph: &mut codegraph_core::graph::Graph,
        stamps: &std::collections::BTreeMap<std::path::PathBuf, u64>,
        replaced: Vec<codegraph_core::graph::Module>,
    ) -> std::collections::BTreeSet<std::path::PathBuf> {
        codegraph_dart_semantics::external::dependencies(root, graph, stamps, replaced)
    }
    fn configuration(path: &std::path::Path) -> bool {
        graph::config::supported(path)
    }
    fn config(root: &std::path::Path, file: &std::path::Path) -> graph::config::ConfigFile {
        graph::config::load(root, file)
    }

    fn link_with_resolved(&mut self, restore: impl FnOnce(&mut codegraph_core::graph::Graph)) {
        codegraph_core::graph::Graph::link_with_resolved::<graph::registry::Registry>(
            self, restore,
        );
    }
    fn link(&mut self) {
        Self::link(self)
    }
    fn into_files(self) -> Vec<graph::Module> {
        Self::into_files(self)
    }
    fn resources(lang: &str) -> bool {
        graph::resources::supports(lang)
    }
    fn supplement(module: &mut graph::Module, text: &str, tree: tree_sitter::Node) {
        graph::supplement(module, text, tree);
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

/// Only IPC bridges augment live call trees. FFI relations live in the
/// syntax snapshot and have their own invalidation scope.
pub fn affects(lang: &str, other: &str) -> bool {
    lang == other || bridges::inputs().any(|set| set.contains(&lang) && set.contains(&other))
}

#[cfg(feature = "python")]
pub use codegraph_python_semantics::callback;
