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
    #[cfg(feature = "rust")]
    if lang == "rust" {
        return codegraph_rust_semantics::contract(g, target);
    }
    let _ = (g, lang, target);
    None
}
pub fn dispatch_kind(lang: &str, kind: &str) -> Option<bool> {
    #[cfg(feature = "rust")]
    if lang == "rust" {
        return codegraph_rust_semantics::dispatch_kind(kind);
    }
    let _ = (lang, kind);
    None
}
pub fn ambiguous(
    g: &Graph,
    base: &Path,
    root: &Path,
    lang: &str,
    tests: bool,
    target: &str,
) -> bool {
    #[cfg(feature = "rust")]
    if lang == "rust" {
        return codegraph_rust_semantics::ambiguous(g, base, root, tests, |p, f| {
            f.matches_target(p, target)
        });
    }
    let _ = (g, base, root, lang, tests, target);
    false
}

pub fn flow(
    g: &Graph,
    agent: bool,
    depth: u64,
    emit: &mut dyn FnMut(&str, &str, String, String),
    flows: Vec<(Id, u64)>,
    seen: &std::collections::HashSet<Id>,
) {
    #[cfg(feature = "python")]
    codegraph_python_semantics::effects::flow(g, agent, depth, emit, flows, seen);
    #[cfg(not(feature = "python"))]
    let _ = (g, agent, depth, emit, flows, seen);
}
