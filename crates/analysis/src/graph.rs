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

mod dart;

mod relations;
pub mod resources;
mod signature;
mod swift;
pub mod targets;
mod typescript;
use crate::language;
pub use extract::extract;
pub use relations::Relation;

use codegraph_api::{Frontend, Receiver, single};
pub use codegraph_core::graph::{
    AnalysisIssue, Call, Effect, Function, Graph, Id, Landmark, Module, Names, Paths, Pipeline,
    dispatch, forwarding, import_path, indexed_path, inference, modules,
};
use config::Mapping;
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
pub trait Lookup: Sized {
    fn script_file(
        &self,
        path: &Path,
        source: &str,
        paths: &HashMap<PathBuf, usize>,
    ) -> Option<usize>;
    fn imported<'a>(
        &'a self,
        file: usize,
        source: &'a str,
        name: &'a str,
        paths: &HashMap<PathBuf, usize>,
    ) -> Option<Id>;
    fn resolve(
        &self,
        from: Id,
        call: &Call,
        names: &HashMap<String, Vec<Id>>,
        paths: &HashMap<PathBuf, usize>,
    ) -> Option<Id>;
}
impl Lookup for Graph {
    fn script_file(
        &self,
        path: &Path,
        source: &str,
        paths: &HashMap<PathBuf, usize>,
    ) -> Option<usize> {
        Some({
            let path = if !source.starts_with('.') {
                self.mapped(path, source)?
            } else {
                import_path(path, source)?
            };
            if let Some(&i) = paths.get(&path) {
                i
            } else {
                let stem = if path.extension().is_some_and(|v| v == "js") {
                    path.with_extension("")
                } else {
                    path
                };
                single(
                    ["ts", "tsx", "js", "jsx", "mts", "cts", "mjs", "cjs"]
                        .into_iter()
                        .flat_map(|ext| {
                            [
                                stem.with_added_extension(ext),
                                stem.join("index").with_extension(ext),
                            ]
                        })
                        .filter_map(|p| paths.get(&p).copied()),
                )?
            }
        })
    }
    // Only follow explicit renames. A cycle or a competing binding needs LSP.
    fn imported<'a>(
        &'a self,
        file: usize,
        source: &'a str,
        name: &'a str,
        paths: &Paths,
    ) -> Option<Id> {
        self.imported_by::<Script>(file, source, name, paths)
    }
    fn resolve(
        &self,
        from: Id,
        call: &Call,
        names: &HashMap<String, Vec<Id>>,
        paths: &HashMap<PathBuf, usize>,
    ) -> Option<Id> {
        let module = &self.files[from.0];
        let lang = language(&module.path)?;
        if lang == "python" {
            return self.resolve_python(from, call, names, paths);
        }
        if lang == "rust" {
            return self.resolve_rust(from, call, names, paths);
        }
        if lang == "dart" {
            return dart::resolve(self, from, call, names.get(&call.name)?, paths);
        }
        if lang == "swift" {
            return swift::resolve(self, from, call, names.get(&call.name)?);
        }
        let local = |id: Id| self.function(id);
        match &call.receiver {
            Receiver::Fixture(line, col) => module
                .functions
                .iter()
                .position(|f| (f.line, f.col) == (*line, *col))
                .map(|i| (from.0, i)),
            Receiver::Unknown | Receiver::Forwarded | Receiver::Inferred(..) => None,
            Receiver::Imported(src, name) => self.imported(from.0, src, name, paths),
            Receiver::Namespace(alias) => {
                let (src, key) = module.imports.get(alias)?;
                if key != "*" {
                    return None;
                }
                self.imported(from.0, src, &call.name, paths)
            }
            Receiver::TraitMethod(..) | Receiver::Typed(_) => None,
            Receiver::This | Receiver::Super | Receiver::Named(_) => {
                let mut owner = match &call.receiver {
                    Receiver::Named(s) => s,
                    Receiver::Super => module.bases.get(&local(from).owner)?,
                    _ => &local(from).owner,
                };
                let mut seen = std::collections::HashSet::new();
                while !owner.is_empty() && seen.insert(owner) {
                    let mut hits = names
                        .get(&call.name)?
                        .iter()
                        .copied()
                        .filter(|&id| id.0 == from.0 && local(id).owner == *owner);
                    if let Some(hit) = hits.next() {
                        return hits.next().is_none().then_some(hit);
                    }
                    owner = module.bases.get(owner)?;
                }
                None
            }
            Receiver::Local => self.local_binding::<Script>(from, call, names, paths),
        }
    }
}
struct Script;
impl codegraph_core::graph::bindings::Bindings for Script {
    fn accepts(p: &Path) -> bool {
        language(p) == Some("typescript")
    }
    fn source(graph: &Graph, file: usize, source: &str, paths: &Paths) -> Option<usize> {
        graph.script_file(&graph.files[file].path, source, paths)
    }
}
