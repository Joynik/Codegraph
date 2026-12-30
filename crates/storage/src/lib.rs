//! Persistent snapshots and incremental publication.
use anyhow::{Context, Result, ensure};
use codegraph_ipc as bridges;
use codegraph_parser as syntax;
use codegraph_project::*;
mod graph {
    pub use codegraph_core::graph::Module;
}
/// Storage depends only on the snapshot contract. The caller selects the analyzer.
pub trait Backend:
    Default
    + serde::Serialize
    + serde::de::DeserializeOwned
    + std::ops::DerefMut<Target = codegraph_core::graph::Graph>
{
    fn link(&mut self);
    fn link_with_resolved(&mut self, restore: impl FnOnce(&mut codegraph_core::graph::Graph));
    fn analyzer_versions() -> Vec<(&'static str, &'static str)>;
    fn bridge_versions() -> Vec<(u16, u16)>;
    fn collect_bridge(
        path: &Path,
        text: &str,
        tree: tree_sitter::Node,
        facts: &mut Vec<bridges::Fact>,
    );
    fn bridge_config(
        _root: &Path,
        _file: &Path,
        _info: &codegraph_core::graph::config::ConfigFile,
        _facts: &mut Vec<bridges::Fact>,
    ) {
    }
    fn link_bridges(
        facts: &[bridges::Fact],
        apps: &std::collections::BTreeSet<PathBuf>,
    ) -> Vec<bridges::Link>;
    /// Additional inputs that invalidate a manifest without becoming graph nodes.
    fn manifest_stamp(_root: &Path, _file: &Path, stamp: u64) -> u64 {
        stamp
    }
    /// A reparsed module may own package data independent of its source text.
    fn has_dependency_cache(_module: &graph::Module) -> bool {
        false
    }
    /// Return modules whose summaries can change when another source changes.
    fn dependencies(
        _root: &Path,
        _graph: &mut codegraph_core::graph::Graph,
        _stamps: &std::collections::BTreeMap<PathBuf, u64>,
        _replaced: Vec<graph::Module>,
    ) -> std::collections::BTreeSet<PathBuf> {
        std::collections::BTreeSet::new()
    }
    fn configuration(path: &Path) -> bool;
    fn config(root: &Path, file: &Path) -> codegraph_core::graph::config::ConfigFile;

    fn into_files(self) -> Vec<graph::Module>;
    fn resources(lang: &str) -> bool;
    fn supplement(_module: &mut graph::Module, _text: &str, _tree: tree_sitter::Node) {}
    fn extract(
        path: &Path,
        text: &str,
        tree: tree_sitter::Node,
        sites: &std::collections::BTreeSet<(usize, usize)>,
        recovery: Option<syntax::Recovery>,
    ) -> graph::Module;
}
pub use index::directory as cache_dir;

use std::{
    fs,
    path::{Path, PathBuf},
};
mod index;
pub mod native;
pub use index::{Generation, Index};
