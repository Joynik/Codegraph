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
    AnalysisIssue, Call, Effect, Function, Graph, Id, Landmark, Module, Names, Paths, Pipeline,
    dispatch, forwarding, import_path, indexed_path, inference, modules,
};

use rust::RustLookup;

pub use rust::rust_file_module;
use std::{
    collections::{BTreeMap, HashMap},
    path::{Path, PathBuf},
};
pub fn file_module(path: &Path) -> Option<&str> {
    if language(path) != Some("python") {
        return rust_file_module(path);
    }
    match path.file_stem()?.to_str()? {
        "__init__" => path.parent()?.file_name()?.to_str(),
        name => Some(name),
    }
}

pub trait TargetMatch: Sized {
    fn matches_target(&self, path: &Path, target: &str) -> bool;
}
impl TargetMatch for Function {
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
pub trait ReceiverLanguage: Sized {
    fn legacy_receiver_language(&self) -> Option<&'static str>;
}
impl ReceiverLanguage for Call {
    fn legacy_receiver_language(&self) -> Option<&'static str> {
        match self.receiver {
            Receiver::TraitMethod(_, _)
            | Receiver::Typed(_)
            | Receiver::Inferred(_, Frontend::Rust) => Some("rust"),
            Receiver::Inferred(_, Frontend::Python) => Some("python"),
            Receiver::Inferred(_, Frontend::TypeScript) => Some("typescript"),
            _ => None,
        }
    }
}
pub trait Link: Sized {
    fn link(&mut self);
}
impl Link for Graph {
    fn link(&mut self) {
        self.link_with::<registry::Registry>()
    }
}
