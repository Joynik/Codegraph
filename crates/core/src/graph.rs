//! Language-neutral call graph. IDs are valid only within one published snapshot.
mod registry;
pub type Paths = HashMap<PathBuf, usize>;
pub type Names = HashMap<String, Vec<Id>>;
/// One static implementation per assembled analyzer. Rules borrow the current snapshot.
pub trait Pipeline {
    type Artifacts;
    fn prepare(graph: &mut Graph, paths: &Paths) -> Self::Artifacts;
    fn finish(graph: &mut Graph, paths: &Paths, artifacts: Self::Artifacts);
    fn rules<'a>(
        graph: &'a Graph,
        path: &Path,
        paths: &'a Paths,
        names: &'a Names,
    ) -> Option<Box<dyn inference::Rules + 'a>>;
    fn resolve(graph: &Graph, from: Id, call: &Call, names: &Names, paths: &Paths) -> Option<Id>;
    fn invoked(graph: &Graph, file: usize, outer: &Call, paths: &Paths) -> Option<bool>;
}
mod compilation;
pub mod config;
pub use config::supported as is_configuration;
mod extract;
mod inference;
pub mod interop;
mod modules;
mod python;
mod rust;

mod dart;
mod dispatch;
mod forwarding;
mod relations;
pub mod resources;
mod signature;
mod swift;
pub mod targets;
mod typescript;
use crate::language;
pub use extract::extract;
pub use relations::Relation;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashMap},
    path::{Path, PathBuf},
};

pub use codegraph_api::Id;
use codegraph_api::{GraphRead, Publish, SiteResolution};
impl GraphRead for Graph {
    type Definition = Function;
    fn definition(&self, id: Id) -> &Function {
        self.function(id)
    }
    fn definitions(&self) -> impl Iterator<Item = (Id, &Function)> {
        Graph::definitions(self)
    }
}
impl Publish for Call {
    fn publish(&mut self, result: SiteResolution) {
        self.to = result.target;
        self.immediate = result.immediate;
    }
}
#[derive(Serialize, Deserialize, Default)]
pub struct Graph {
    pub files: Vec<Module>,
    pub configs: BTreeMap<PathBuf, config::ConfigFile>,
    #[serde(skip)]
    modules: modules::Modules,
    #[serde(skip)]
    dispatch: dispatch::Dispatch,
    #[serde(skip)]
    targets: targets::Map,
    #[serde(skip)]
    reverse: std::sync::OnceLock<Reverse>,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum AnalysisIssue {
    Syntax(usize, usize),
    Embedded,
    FragmentLimit,
}
impl Module {
    pub fn flag(&mut self, issue: AnalysisIssue) {
        self.incomplete = true;
        if !self.issues.contains(&issue) {
            self.issues.push(issue);
        }
    }
}

// Preserve definition and source order, including unresolved receiver calls.
// Resolved aliases belong to the destination's bucket, not the spelling at the call site.
#[derive(Default)]
struct Reverse {
    callbacks: HashMap<Id, Vec<(Id, usize)>>,
    calls: HashMap<String, Vec<(Id, usize)>>,
    indirect: HashMap<String, Vec<usize>>,
}
#[derive(Serialize, Deserialize, Clone)]
pub struct Module {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    endpoints: Vec<interop::Endpoint>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    builds: Vec<compilation::Fact>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    dom: Option<Box<resources::dom::Data>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    dart_imports: Vec<dart::Import>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    swift: Option<Box<swift::Data>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    facts: Option<Box<inference::Facts>>,
    pub path: PathBuf,
    pub functions: Vec<Function>,
    #[serde(with = "relations::storage")]
    pub relations: Vec<Relation>,
    globs: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    inline: Vec<modules::Namespace>,
    children: Vec<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    child_paths: BTreeMap<String, PathBuf>,
    imports: BTreeMap<String, (String, String)>,
    exports: BTreeMap<String, (String, String)>,
    bases: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    python_bases: BTreeMap<String, Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub swift_hashes: Option<(u128, Option<u128>)>,
    pub incomplete: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub issues: Vec<AnalysisIssue>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub links_incomplete: bool,
    pub indirect: Vec<String>,
}
#[derive(Serialize, Deserialize, Clone)]
pub struct Function {
    pub name: String,
    pub owner: String,
    pub line: usize,
    pub col: usize,
    pub end: usize,
    pub test: bool,
    parent: Option<usize>,
    #[serde(default)]
    invokes_first: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub flow: Vec<Landmark>,
    pub calls: Vec<Call>,
}

#[derive(Serialize, Deserialize, Clone)]
pub struct Landmark {
    pub role: Box<str>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub condition: Option<Box<str>>,
    pub line: usize,
    pub end: usize,
}
#[derive(Serialize, Deserialize, Clone, Copy)]
#[serde(rename_all = "lowercase")]
#[derive(Debug)]
pub enum Effect {
    Read,
    Write,
    Delete,
    Process,
    Network,
    Event,
    State,
    Database,
}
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

impl Function {
    pub fn immediate_via(&self, c: &Call) -> Option<&str> {
        if !c.immediate {
            return None;
        }
        Some(&self.calls.get(c.via? as usize)?.name)
    }
    pub fn matches_target(&self, path: &Path, target: &str) -> bool {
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

    pub fn label(&self) -> String {
        if self.owner.is_empty() {
            self.name.clone()
        } else {
            format!("{}.{}", self.owner, self.name)
        }
    }
}
#[derive(Serialize, Deserialize, Clone)]
pub struct Call {
    // The disk graph stays immutable. Keep the original destination when a
    // query overlays a different semantic target.
    #[serde(skip)]
    pub confirmed: bool,
    #[serde(skip)]
    pub displaced: Option<Box<Id>>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub context_manager: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_mode: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub operation: Option<Box<str>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effect: Option<Effect>,
    pub name: String,
    pub line: usize,
    pub col: usize,
    pub render: bool,
    pub callback: bool,
    #[serde(default)]
    pub lambda_body: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    via: Option<u32>,
    #[serde(default)]
    pub immediate: bool,
    receiver: Receiver,
    pub to: Option<Id>,
}
impl Call {
    pub fn forwarded_call(&self) -> bool {
        self.receiver == Receiver::Forwarded
    }

    pub fn legacy_receiver_language(&self) -> Option<&'static str> {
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
use codegraph_api::single;
use codegraph_api::{Frontend, Receiver};
// Resolve an indexed path lexically. Never consult the filesystem or
// accept a parent component that escapes the snapshot.
fn indexed_path(path: &Path) -> Option<PathBuf> {
    let mut result = PathBuf::new();
    for component in path.components() {
        match component {
            std::path::Component::Normal(name) => result.push(name),
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir if result.pop() => {}
            _ => return None,
        }
    }
    Some(result)
}
fn import_path(file: &Path, source: &str) -> Option<PathBuf> {
    let mut path = file.parent()?.to_owned();
    if !source.starts_with("./") && !source.starts_with("../") {
        return None;
    }
    for part in source.split('/') {
        match part {
            "." => {}
            ".." => {
                if !path.pop() {
                    return None;
                }
            }
            other => path.push(other),
        }
    }
    Some(path)
}

impl Graph {
    pub fn function(&self, id: Id) -> &Function {
        &self.files[id.0].functions[id.1]
    }
    pub fn definitions(&self) -> impl Iterator<Item = (Id, &Function)> {
        self.files.iter().enumerate().flat_map(|(i, file)| {
            file.functions
                .iter()
                .enumerate()
                .map(move |(j, f)| ((i, j), f))
        })
    }
    pub fn containing(&self, file: &Path, name: &str, line: usize) -> Option<Id> {
        single(
            self.definitions()
                .filter(|(id, f)| {
                    self.files[id.0].path == file
                        && f.name == name
                        && (f.line..=f.end).contains(&line)
                })
                .map(|(id, _)| id),
        )
    }
    fn reverse(&self) -> &Reverse {
        self.reverse.get_or_init(|| {
            let mut reverse = Reverse::default();
            for (i, file) in self.files.iter().enumerate() {
                for name in &file.indirect {
                    reverse.indirect.entry(name.clone()).or_default().push(i);
                }
            }
            for (from, f) in self.definitions() {
                for (offset, call) in f.calls.iter().enumerate() {
                    if call.callback {
                        if let Some(to) = call.to {
                            reverse
                                .callbacks
                                .entry(to)
                                .or_default()
                                .push((from, offset));
                        }
                        continue;
                    }
                    let name = call.to.map_or(&call.name, |id| &self.function(id).name);
                    reverse
                        .calls
                        .entry(name.clone())
                        .or_default()
                        .push((from, offset));
                }
            }
            reverse
        })
    }
    pub fn callbacks_to(&self, id: Id) -> impl Iterator<Item = (Id, &Call)> {
        self.reverse()
            .callbacks
            .get(&id)
            .into_iter()
            .flatten()
            .map(|&(from, offset)| (from, &self.function(from).calls[offset]))
    }
    pub fn indirect_files(&self, name: &str) -> impl Iterator<Item = &Module> {
        self.reverse()
            .indirect
            .get(name)
            .into_iter()
            .flatten()
            .map(|&i| &self.files[i])
    }
    pub fn candidates(&self, to: Id) -> impl Iterator<Item = (Id, &Call)> {
        self.reverse()
            .calls
            .get(&self.function(to).name)
            .into_iter()
            .flatten()
            .map(|&(id, n)| (id, &self.function(id).calls[n]))
    }
    pub fn incoming(&self, to: Id) -> impl Iterator<Item = (Id, &Call)> {
        self.candidates(to)
            .filter(move |(_, call)| call.to == Some(to))
    }
    pub fn invalidate_reverse(&mut self) {
        self.reverse.take();
    }
    pub fn link(&mut self) {
        self.link_with::<registry::Registry>()
    }
    pub fn link_with<P: Pipeline>(&mut self) {
        self.reverse.take();
        self.files.sort_by(|a, b| a.path.cmp(&b.path));
        let mut names: HashMap<String, Vec<Id>> = HashMap::new();
        for (id, f) in self.definitions() {
            names.entry(f.name.clone()).or_default().push(id)
        }
        let paths: HashMap<_, _> = self
            .files
            .iter()
            .enumerate()
            .map(|(i, m)| (m.path.clone(), i))
            .collect();
        let artifacts = P::prepare(self, &paths);
        let mut resolutions = Vec::new();
        for (id, f) in self.definitions() {
            for call in &f.calls {
                let immediate = call
                    .via
                    .and_then(|v| f.calls.get(v as usize))
                    .and_then(|outer| P::invoked(self, id.0, outer, &paths))
                    .unwrap_or(false);
                resolutions.push(SiteResolution {
                    target: P::resolve(self, id, call, &names, &paths),
                    immediate,
                })
            }
        }
        for (call, result) in self
            .files
            .iter_mut()
            .flat_map(|m| &mut m.functions)
            .flat_map(|f| &mut f.calls)
            .zip(resolutions)
        {
            call.publish(result);
        }
        // Interpret local expression facts after all ordinary calls have been
        // linked. Recompute against current declarations even in unchanged files.
        // Publish a round atomically. Only revisit functions with new evidence.
        let mut active = std::collections::HashSet::new();
        // Retain reverse dependencies until the missing call receives a target.
        let mut waiting = HashMap::<(Id, (usize, usize)), Vec<usize>>::new();
        let mut retry = std::collections::HashSet::new();
        for round in 0..32 {
            let mut inferred = Vec::new();
            for (i, module) in self.files.iter().enumerate() {
                if module.incomplete || module.facts.is_none() {
                    continue;
                }
                let Some(engine) = P::rules(self, &module.path, &paths, &names) else {
                    continue;
                };
                let engine = inference::Engine::new(self, engine);
                for (j, f) in module.functions.iter().enumerate() {
                    if round > 0 && !active.contains(&(i, j)) {
                        continue;
                    }
                    for (n, call) in f.calls.iter().enumerate() {
                        if round == 0 && call.to.is_some()
                            || round > 0 && !retry.contains(&((i, j), n))
                        {
                            continue;
                        }
                        engine.begin_call();
                        let target = match call.receiver {
                            Receiver::Inferred(key, _)
                                if names.contains_key(&call.name) || engine.redirects(call) =>
                            {
                                engine.resolve((i, j), key, call)
                            }
                            _ => None,
                        }
                        .or_else(|| engine.conversion((i, j), call));
                        if let Some(to) = target
                            && call.to != Some(to)
                        {
                            inferred.push(((i, j), n, to));
                        }
                        // A provisional target can change once the input call's
                        // signature (including reference information) becomes available.
                        engine.dependencies(|site| {
                            let list = waiting.entry(((i, j), site)).or_default();
                            if list.last() != Some(&n) {
                                list.push(n);
                            }
                        });
                    }
                }
            }
            if inferred.is_empty() {
                break;
            }
            active.clear();
            retry.clear();
            for (id @ (i, j), n, to) in inferred {
                let call = &mut self.files[i].functions[j].calls[n];
                call.to = Some(to);
                if let Some(indices) = waiting.remove(&(id, (call.line, call.col))) {
                    active.insert(id);
                    retry.extend(indices.into_iter().map(|index| (id, index)));
                }
            }
            if retry.is_empty() {
                break;
            }
        }
        forwarding::link(self);
        self.targets = targets::Map::default();
        self.modules = modules::Modules::default();
        self.dispatch = dispatch::Dispatch::default();
        P::finish(self, &paths, artifacts);
    }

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
