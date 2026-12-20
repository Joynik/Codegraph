//! Persistent snapshots and incremental publication.
use anyhow::{Context, Result, ensure};
use codegraph_bridge_tauri as bridges;
use codegraph_parser as syntax;
use codegraph_project::*;
mod graph {
    pub use codegraph_core::graph::Module;
    pub use codegraph_manifests::config;
}
/// Storage depends only on the snapshot contract. The caller selects the analyzer.
pub trait Backend:
    Default
    + serde::Serialize
    + serde::de::DeserializeOwned
    + std::ops::DerefMut<Target = codegraph_core::graph::Graph>
{
    fn link(&mut self);
    fn into_files(self) -> Vec<graph::Module>;
    fn resources(lang: &str) -> bool;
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
pub use index::{Generation, Index};
