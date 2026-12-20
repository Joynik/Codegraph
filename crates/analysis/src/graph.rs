//! Compose registered frontends, workspace policies and bridge passes.
mod compilation;
pub use codegraph_project::config;
mod registry;
pub use config::supported as is_configuration;
mod extract;

pub mod interop;

use codegraph_python_semantics as python;
use codegraph_rust_semantics as rust;
use python::PythonLookup;

use codegraph_dart_semantics as dart;

mod relations;
use crate::language;
use codegraph_swift_semantics as swift;
use codegraph_typescript_semantics as typescript;
pub use codegraph_web_semantics as resources;
pub use extract::extract;
pub use relations::Relation;
pub use swift::targets;
use typescript::ScriptLookup;

use codegraph_api::{Frontend, Receiver};
pub use codegraph_core::graph::{
    AnalysisIssue, Call, Effect, Function, Id, Landmark, Module, Names, Paths, Pipeline, dispatch,
    forwarding, import_path, indexed_path, inference, modules,
};

use rust::RustLookup;

use std::{
    collections::{BTreeMap, HashMap},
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
