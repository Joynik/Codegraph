//! Compose registered frontends, workspace policies and bridge passes.
mod compilation;
pub use codegraph_manifests::config;
pub(crate) mod registry;
pub use config::supported as is_configuration;
mod extract;

pub mod interop;

use crate::language;
pub use codegraph_api::Relation;
#[cfg(feature = "swift")]
pub use codegraph_swift_semantics::targets;
#[cfg(any(feature = "typescript", feature = "html", feature = "css"))]
pub use codegraph_web_semantics as resources;
pub use extract::extract;
#[cfg(not(any(feature = "typescript", feature = "html", feature = "css")))]
pub mod resources {
    pub fn candidate(_: &str) -> bool {
        false
    }
    pub fn property_use(_: &super::Relation) -> bool {
        false
    }
    pub fn property_definition(
        _: &super::Relation,
        _: &super::Relation,
        _: (usize, usize),
    ) -> bool {
        false
    }

    pub const LANGUAGES: [&str; 0] = [];
    pub fn supports(_: &str) -> bool {
        false
    }
    pub fn resource(_: &str) -> bool {
        false
    }
    pub fn query_language(_: &str) -> bool {
        false
    }
    pub fn relation(_: &str) -> bool {
        false
    }
    pub fn dom_edge(_: &str) -> bool {
        false
    }
}

pub use codegraph_core::graph::{
    AnalysisIssue, Call, Effect, Function, Id, Landmark, Module, Names, Paths, Pipeline, dispatch,
    forwarding, import_path, indexed_path, inference, modules,
};

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};

pub fn file_module(path: &Path) -> Option<&str> {
    codegraph_languages::source_rules(path).module?(path)
}
pub trait MatchesTarget {
    fn matches_target(&self, path: &Path, target: &str) -> bool;
}
impl MatchesTarget for Function {
    fn matches_target(&self, path: &Path, target: &str) -> bool {
        if self.name == target {
            return true;
        }
        let Some((owner, name)) = target.rsplit_once('.') else {
            return false;
        };
        !owner.is_empty()
            && name == self.name
            && (self.owner == owner || (self.owner.is_empty() && file_module(path) == Some(owner)))
    }
}

/// Preserve the application API while allowing different link pipelines in the engine.
#[derive(Default, serde::Serialize, serde::Deserialize)]
#[serde(transparent)]
pub struct Graph(codegraph_core::graph::Graph);
impl std::ops::Deref for Graph {
    type Target = codegraph_core::graph::Graph;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}
impl std::ops::DerefMut for Graph {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}
impl Graph {
    pub fn into_files(self) -> Vec<Module> {
        self.0.files
    }
    pub fn link(&mut self) {
        self.0.link_with::<registry::Registry>()
    }
}

pub fn contract(g: &Graph, lang: &str, target: &str) -> Option<(PathBuf, usize, usize)> {
    registry::by_language(lang)?.contract(g, target)
}
pub fn dispatch_kind(lang: &str, kind: &str) -> Option<bool> {
    registry::by_language(lang)?.dispatch_kind(kind)
}
pub fn ambiguous(
    g: &Graph,
    base: &Path,
    root: &Path,
    lang: &str,
    tests: bool,
    target: &str,
) -> bool {
    registry::by_language(lang).is_some_and(|p| {
        p.ambiguous(g, base, root, tests, &|path, f| {
            f.matches_target(path, target)
        })
    })
}
pub fn flow(lang: &str) -> Option<codegraph_frontend::FlowReporter> {
    registry::by_language(lang)?.flow()
}

pub(crate) fn supplement(module: &mut Module, text: &str, tree: tree_sitter::Node) {
    if let Some(analyzer) = language(&module.path).and_then(registry::by_language) {
        analyzer.supplement(module, text, tree, interop::observe);
    }
}
