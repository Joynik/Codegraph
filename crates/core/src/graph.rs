//! Language-neutral call graph. IDs are valid only within one published snapshot.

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
pub mod bindings;
pub use codegraph_model::{AnalysisIssue, Call, Effect, Function, Landmark, Module, config};
pub mod dispatch;
pub mod forwarding;
pub mod inference;
pub mod modules;

pub mod targets;
pub use codegraph_api::Relation;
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
#[derive(Serialize, Deserialize, Default)]
pub struct Graph {
    pub files: Vec<Module>,
    pub configs: BTreeMap<PathBuf, config::ConfigFile>,
    #[serde(skip)]
    pub modules: modules::Modules,
    #[serde(skip)]
    pub dispatch: dispatch::Dispatch,
    #[serde(skip)]
    pub targets: targets::Map,
    #[serde(skip)]
    reverse: std::sync::OnceLock<Reverse>,
}

// Preserve definition and source order, including unresolved receiver calls.
// Resolved aliases belong to the destination's bucket, not the spelling at the call site.
#[derive(Default)]
struct Reverse {
    callbacks: HashMap<Id, Vec<(Id, usize)>>,
    calls: HashMap<String, Vec<(Id, usize)>>,
    indirect: HashMap<String, Vec<usize>>,
}
use codegraph_api::Receiver;
use codegraph_api::single;
// Resolve an indexed path lexically. Never consult the filesystem or
// accept a parent component that escapes the snapshot.
pub fn indexed_path(path: &Path) -> Option<PathBuf> {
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
pub fn import_path(file: &Path, source: &str) -> Option<PathBuf> {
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
        // Linked modules are sorted by relative path.
        let i = self
            .files
            .binary_search_by(|m| m.path.as_path().cmp(file))
            .ok()?;
        single(
            self.files[i]
                .functions
                .iter()
                .enumerate()
                .filter(|(_, f)| f.name == name && (f.line..=f.end).contains(&line))
                .map(|(j, _)| (i, j)),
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
                    if let Some(bucket) = reverse.calls.get_mut(name) {
                        bucket.push((from, offset));
                    } else {
                        reverse.calls.insert(name.clone(), vec![(from, offset)]);
                    }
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
    pub fn link_with<P: Pipeline>(&mut self) {
        self.link_with_resolved::<P>(|_| {});
    }
    /// Install provider-resolved sites after resolution and before bridge validation.
    pub fn link_with_resolved<P: Pipeline>(&mut self, restore: impl FnOnce(&mut Self)) {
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
                        .or_else(|| engine.conversion((i, j), call))
                        .or_else(|| engine.qualified((i, j), call));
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
        restore(self);
        P::finish(self, &paths, artifacts);
    }
}
impl Graph {
    pub fn method_owner(&self, id: Id) -> &str {
        self.files[id.0]
            .facts
            .as_ref()
            .and_then(|facts| facts.generic_owners.get(&id.1))
            .map(String::as_str)
            .unwrap_or(&self.function(id).owner)
    }
}
