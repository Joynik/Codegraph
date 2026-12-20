//! Compose registered frontends, workspace policies and bridge passes.
mod compilation;
pub use codegraph_manifests::config;
pub(crate) mod registry;
pub use config::supported as is_configuration;
mod extract;

pub mod interop;

#[cfg(feature = "python")]
use codegraph_python_semantics as python;
#[cfg(feature = "rust")]
use codegraph_rust_semantics as rust;

#[cfg(feature = "dart")]
use codegraph_dart_semantics as dart;

use crate::language;
pub use codegraph_api::Relation;
#[cfg(not(feature = "swift"))]
pub use codegraph_manifests::targets;
#[cfg(feature = "swift")]
use codegraph_swift_semantics as swift;
#[cfg(feature = "typescript")]
use codegraph_typescript_semantics as typescript;
#[cfg(any(feature = "typescript", feature = "html", feature = "css"))]
pub use codegraph_web_semantics as resources;
pub use extract::extract;
#[cfg(feature = "swift")]
pub use swift::targets;
#[cfg(not(any(feature = "typescript", feature = "html", feature = "css")))]
pub mod resources {
    pub const LANGUAGES: [&str; 0] = [];
    pub fn supports(_: &str) -> bool {
        false
    }
    pub fn resource(_: &str) -> bool {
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

pub use codegraph_model::{file_module, rust_file_module};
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
