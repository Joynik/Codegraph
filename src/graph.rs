//! Language-neutral call graph. IDs are valid only within one published snapshot.
mod extract;
use crate::language;
pub(crate) use extract::extract;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashMap},
    path::{Path, PathBuf},
};

pub type Id = (usize, usize);
#[derive(Serialize, Deserialize, Default)]
pub struct Graph {
    pub files: Vec<Module>,
}
#[derive(Serialize, Deserialize, Clone)]
pub struct Module {
    pub path: PathBuf,
    pub functions: Vec<Function>,
    imports: BTreeMap<String, (String, String)>,
    pub incomplete: bool,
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
    pub calls: Vec<Call>,
}
impl Function {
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
    pub name: String,
    pub line: usize,
    pub col: usize,
    pub render: bool,
    receiver: Receiver,
    pub to: Option<Id>,
}
#[derive(Serialize, Deserialize, Clone, PartialEq)]
enum Receiver {
    Local,
    This,
    Named(String),
    Unknown,
}

fn single<T>(mut iter: impl Iterator<Item = T>) -> Option<T> {
    let first = iter.next()?;
    iter.next().is_none().then_some(first)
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

fn crate_dir(file: &Path) -> Option<&Path> {
    file.ancestors().find(|p| p.ends_with("src"))
}

fn rust_module(file: &Path, source: &str, paths: &HashMap<PathBuf, usize>) -> Option<usize> {
    let mut path = crate_dir(file)?.to_owned();
    for segment in source.strip_prefix("crate::")?.split("::") {
        if segment.is_empty() || !segment.chars().all(|c| c.is_alphanumeric() || c == '_') {
            return None;
        }
        path.push(segment)
    }
    single(
        [path.with_extension("rs"), path.join("mod.rs")]
            .into_iter()
            .filter_map(|p| paths.get(&p).copied()),
    )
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
    pub fn incoming(&self, to: Id) -> impl Iterator<Item = (Id, &Call)> {
        self.definitions().flat_map(move |(id, f)| {
            f.calls
                .iter()
                .filter(move |c| c.to == Some(to))
                .map(move |c| (id, c))
        })
    }
    pub(crate) fn link(&mut self) {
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
        let mut resolutions = Vec::new();
        for (id, f) in self.definitions() {
            for call in &f.calls {
                resolutions.push(self.resolve(id, call, &names, &paths))
            }
        }
        for (call, to) in self
            .files
            .iter_mut()
            .flat_map(|m| &mut m.functions)
            .flat_map(|f| &mut f.calls)
            .zip(resolutions)
        {
            call.to = to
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
        let local = |id: Id| self.function(id);
        match &call.receiver {
            Receiver::Unknown => None,
            Receiver::Named(source) if source.starts_with("crate::") => {
                let file = rust_module(&module.path, source, paths)?;
                single(
                    names
                        .get(&call.name)?
                        .iter()
                        .copied()
                        .filter(|&id| id.0 == file && local(id).owner.is_empty()),
                )
            }
            Receiver::This | Receiver::Named(_) => {
                let owner = if let Receiver::Named(s) = &call.receiver {
                    s
                } else {
                    &local(from).owner
                };
                if owner.is_empty() {
                    return None;
                }
                single(names.get(&call.name)?.iter().copied().filter(|&id| {
                    let same_module = id.0 == from.0
                        || (lang == "rust"
                            && crate_dir(&module.path).is_some_and(|root| {
                                crate_dir(&self.files[id.0].path) == Some(root)
                            }));
                    same_module
                        && language(&self.files[id.0].path) == Some(lang)
                        && local(id).owner == *owner
                }))
            }
            Receiver::Local => {
                if let Some((source, original)) = module.imports.get(&call.name) {
                    if module.functions.iter().any(|f| f.name == call.name) {
                        return None;
                    }
                    if lang == "rust" {
                        let file = rust_module(&module.path, source, paths)?;
                        return single(
                            names
                                .get(original)?
                                .iter()
                                .copied()
                                .filter(|&id| id.0 == file && local(id).owner.is_empty()),
                        );
                    }
                    let path = import_path(&module.path, source)?;
                    let file = if let Some(i) = paths.get(&path) {
                        *i
                    } else {
                        let extensions: &[&str] = match lang {
                            "typescript" => &["ts", "tsx", "js", "jsx", "mts", "cts", "mjs", "cjs"],
                            "python" => &["py"],
                            _ => return None,
                        };
                        let stem = if path.extension().is_some_and(|v| v == "js") {
                            path.with_extension("")
                        } else {
                            path
                        };
                        let mut candidates = vec![];
                        for ext in extensions {
                            for candidate in [
                                stem.with_extension(ext),
                                stem.join("index").with_extension(ext),
                            ] {
                                if let Some(i) = paths.get(&candidate) {
                                    candidates.push(*i)
                                }
                            }
                        }
                        single(candidates.into_iter())?
                    };
                    return single(names.get(original)?.iter().copied().filter(|&id| {
                        id.0 == file
                            && local(id).owner.is_empty()
                            && language(&self.files[file].path) == Some(lang)
                    }));
                }
                let options = names.get(&call.name)?;
                let mut scope = Some(from.1);
                loop {
                    let mut hits = options.iter().copied().filter(|&id| {
                        id.0 == from.0
                            && local(id).parent == scope
                            && (scope.is_some() || local(id).owner.is_empty())
                    });
                    if let Some(hit) = hits.next() {
                        return hits.next().is_none().then_some(hit);
                    }
                    scope = local((from.0, scope?)).parent;
                }
            }
        }
    }
}
