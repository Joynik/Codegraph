//! Compose registered frontends, workspace policies and bridge passes.
mod compilation;
pub use codegraph_project::config;
mod registry;
pub use config::supported as is_configuration;
mod extract;

pub mod interop;

mod python;
mod rust;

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
use rust::{RustLookup, package::CargoLookup};

use std::{
    collections::{BTreeMap, HashMap},
    path::{Path, PathBuf},
};
/// File-based Rust module qualifier for free functions.
pub fn rust_file_module(path: &Path) -> Option<&str> {
    if path.extension()? != "rs" {
        return None;
    }
    match path.file_stem()?.to_str()? {
        "mod" => path.parent()?.file_name()?.to_str(),
        "main" | "lib" => None,
        stem => Some(stem),
    }
}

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
    fn python_file(
        &self,
        path: &Path,
        source: &str,
        paths: &HashMap<PathBuf, usize>,
    ) -> Option<usize>;
    fn invoked(&self, file: usize, outer: &Call, paths: &HashMap<PathBuf, usize>) -> Option<bool>;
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
    fn python_file(
        &self,
        path: &Path,
        source: &str,
        paths: &HashMap<PathBuf, usize>,
    ) -> Option<usize> {
        let mut roots = Vec::new();
        if source.starts_with('.') {
            roots.push(import_path(path, source)?);
        } else {
            let root = path
                .ancestors()
                .skip(1)
                .find(|dir| {
                    self.configs.contains_key(&dir.join("pyproject.toml"))
                        || paths.contains_key(&dir.join("setup.py"))
                })
                .unwrap_or(Path::new(""));
            roots.push(root.join(source));
            roots.push(root.join("src").join(source));
        }
        single(
            roots
                .into_iter()
                .flat_map(|p| [p.with_added_extension("py"), p.join("__init__.py")])
                .filter_map(|p| paths.get(&p).copied()),
        )
    }
    fn invoked(&self, file: usize, outer: &Call, paths: &HashMap<PathBuf, usize>) -> Option<bool> {
        let module = &self.files[file];
        let (index, name) = match &outer.receiver {
            Receiver::Local => match module.imports.get(&outer.name) {
                Some((src, name)) => (self.python_file(&module.path, src, paths)?, name),
                None => (file, &outer.name),
            },
            Receiver::Imported(src, name) => (self.python_file(&module.path, src, paths)?, name),
            _ => return None,
        };
        let dest = &self.files[index];
        if dest.incomplete {
            return None;
        }
        single(dest.functions.iter().filter(|f| {
            f.parent.is_none()
                && ((f.owner.is_empty() && f.name == *name)
                    || (f.owner == *name && matches!(f.name.as_str(), "__new__" | "__init__")))
        }))
        .map(|f| f.invokes_first)
    }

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
        mut file: usize,
        mut source: &'a str,
        mut name: &'a str,
        paths: &HashMap<PathBuf, usize>,
    ) -> Option<Id> {
        let mut seen = std::collections::HashSet::new();
        loop {
            let path = &self.files[file].path;
            let lang = language(path)?;
            file = if lang == "rust" {
                self.rust_source(file, source, paths)?
            } else if lang == "python" {
                self.python_file(path, source, paths)?
            } else {
                self.script_file(path, source, paths)?
            };
            if lang == "rust" && self.modules.scope(file).is_some() {
                return match self.modules.value(file, name)? {
                    modules::Symbol::Function(id) => Some(id),
                    _ => None,
                };
            }
            let m = self.files.get(file)?;
            if m.incomplete || language(&m.path) != Some(lang) || !seen.insert((file, name)) {
                return None;
            }
            if lang == "python"
                && let Some((src, original)) = m.imports.get(name)
            {
                if original == "*"
                    || src.is_empty()
                    || m.functions
                        .iter()
                        .any(|f| f.parent.is_none() && f.owner.is_empty() && f.name == name)
                {
                    return None;
                }
                source = src;
                name = original;
                continue;
            }
            if let Some((src, original)) = m.exports.get(name) {
                if !src.is_empty() {
                    if m.functions
                        .iter()
                        .any(|f| f.name == name && f.owner.is_empty())
                    {
                        return None;
                    }
                    source = src;
                    name = original;
                    continue;
                }
                name = original;
                if let Some((src, original)) = m.imports.get(name) {
                    source = src;
                    name = original;
                    continue;
                }
            }
            return single(
                m.functions
                    .iter()
                    .enumerate()
                    .filter(|(_, f)| f.name == name && f.owner.is_empty())
                    .map(|(i, _)| (file, i)),
            );
        }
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
                    if lang != "python" || src.is_empty() || key.is_empty() {
                        return None;
                    }
                    // from pkg import submodule [as alias]
                    let submodule = format!("{}/{}", src.trim_end_matches('/'), key);
                    return self.imported(from.0, &submodule, &call.name, paths);
                }
                self.imported(from.0, src, &call.name, paths)
            }
            Receiver::TraitMethod(owner, base) => {
                let id = self.rust_method(from.0, owner, &call.name, paths)?;
                let target = self.function(id);
                let expected = format!("{base}.{}", call.name);
                self.files[id.0]
                    .relations
                    .iter()
                    .any(|r| {
                        r.kind == "implements-method"
                            && (r.line, r.column) == (target.line, target.col)
                            && r.detail.rsplit("::").next() == Some(expected.as_str())
                    })
                    .then_some(id)
            }
            Receiver::This
                if lang == "rust"
                    && let Some(id) =
                        self.rust_method(from.0, self.method_owner(from), &call.name, paths) =>
            {
                Some(id)
            }
            Receiver::Typed(owner) => self.rust_method(from.0, owner, &call.name, paths),
            Receiver::Named(source)
                if lang == "rust"
                    && source.starts_with(char::is_uppercase)
                    && let Some(target) = self.rust_method(from.0, source, &call.name, paths) =>
            {
                Some(target)
            }
            Receiver::Named(source)
                if lang == "rust"
                    && source
                        .rsplit_once("::")
                        .is_some_and(|(_, ty)| ty.starts_with(char::is_uppercase)) =>
            {
                self.rust_method(from.0, source, &call.name, paths)
            }
            Receiver::Named(source)
                if lang == "rust"
                    && matches!(source.split("::").next(), Some("crate" | "self" | "super")) =>
            {
                self.imported(from.0, source, &call.name, paths)
            }
            Receiver::Named(source) if lang == "rust" && source.starts_with(char::is_lowercase) => {
                self.rust_binding(from.0, Some(source), &call.name, paths)
            }
            Receiver::This | Receiver::Super | Receiver::Named(_) => {
                if lang == "python" {
                    let owner = match &call.receiver {
                        Receiver::Named(s) => s,
                        _ => &local(from).owner,
                    };
                    let skip = usize::from(call.receiver == Receiver::Super);
                    return python::PythonRules {
                        graph: self,
                        paths,
                        names,
                    }
                    .lookup(from.0, owner, &call.name, skip);
                }
                let mut owner = match &call.receiver {
                    Receiver::Named(s) => s,
                    Receiver::Super => module.bases.get(&local(from).owner)?,
                    _ => &local(from).owner,
                };
                let mut seen = std::collections::HashSet::new();
                while !owner.is_empty() && seen.insert(owner) {
                    let origin = (lang == "rust")
                        .then(|| self.rust_type(from.0, owner, paths))
                        .flatten();
                    let mut hits = names.get(&call.name)?.iter().copied().filter(|&id| {
                        let candidate = &local(id).owner;
                        if candidate.is_empty() {
                            return false;
                        }
                        if id.0 == from.0
                            && candidate == owner
                            && (lang != "rust" || self.method_owner(id) == owner)
                        {
                            return true;
                        }
                        origin.is_some()
                            && language(&self.files[id.0].path) == Some("rust")
                            && self.rust_type(id.0, candidate, paths) == origin
                    });
                    if let Some(hit) = hits.next() {
                        return hits.next().is_none().then_some(hit);
                    }
                    owner = module.bases.get(owner)?;
                }
                None
            }
            Receiver::Local => {
                if lang == "rust"
                    && !module.inline.is_empty()
                    && let Some(options) = names.get(&call.name)
                {
                    for namespace in module
                        .inline
                        .iter()
                        .rev()
                        .filter(|s| s.contains((call.line, call.col)))
                    {
                        let mut candidates = options
                            .iter()
                            .copied()
                            .filter(|&id| {
                                let f = local(id);
                                id.0 == from.0
                                    && f.parent.is_none()
                                    && f.owner.is_empty()
                                    && module
                                        .inline
                                        .iter()
                                        .rev()
                                        .find(|s| s.contains((f.line, f.col)))
                                        .is_some_and(|s| s.start == namespace.start)
                            })
                            .peekable();
                        if candidates.peek().is_some()
                            && !options
                                .iter()
                                .any(|&id| id.0 == from.0 && local(id).parent == Some(from.1))
                        {
                            return single(candidates);
                        }
                    }
                }
                if let Some((source, original)) = module.imports.get(&call.name) {
                    if module.functions.iter().any(|f| f.name == call.name) {
                        return None;
                    }
                    return self.imported(from.0, source, original, paths);
                }
                let options = names.get(&call.name)?;
                let mut scope = Some(from.1);
                loop {
                    let mut hits = options.iter().copied().filter(|&id| {
                        id.0 == from.0
                            && local(id).parent == scope
                            && (lang != "rust"
                                || module.inline.iter().all(|s| {
                                    !s.contains((local(id).line, local(id).col))
                                        || s.contains((call.line, call.col))
                                }))
                            && (scope.is_some() || local(id).owner.is_empty())
                    });
                    if let Some(hit) = hits.next() {
                        let Some(second) = hits.next() else {
                            return Some(hit);
                        };
                        if lang != "rust" {
                            return None;
                        }
                        return self.active_rust_definition([hit, second].into_iter().chain(hits));
                    }
                    let Some(current) = scope else {
                        return if lang == "rust" {
                            self.rust_binding(from.0, None, &call.name, paths)
                        } else {
                            None
                        };
                    };
                    scope = local((from.0, current)).parent;
                }
            }
        }
    }
}
