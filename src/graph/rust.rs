use super::*;
fn crate_dir(file: &Path) -> Option<&Path> {
    file.ancestors().find(|p| p.ends_with("src"))
}

pub(super) fn rust_module(
    file: &Path,
    source: &str,
    paths: &HashMap<PathBuf, usize>,
) -> Option<usize> {
    let root = crate_dir(file)?;
    let mut path = if matches!(file.file_name()?.to_str()?, "lib.rs" | "main.rs" | "mod.rs") {
        file.parent()?.to_owned()
    } else {
        file.with_extension("")
    };
    let mut parts = source.split("::").peekable();
    match *parts.peek()? {
        "crate" => {
            parts.next();
            path = root.to_owned();
        }
        "self" => {
            parts.next();
        }
        "super" => {
            while parts.peek() == Some(&"super") {
                parts.next();
                if path == root || !path.pop() {
                    return None;
                }
            }
        }
        _ => return None,
    }
    if path == root && parts.peek().is_none() {
        return single(
            ["lib.rs", "main.rs"]
                .into_iter()
                .filter_map(|f| paths.get(&root.join(f)).copied()),
        );
    }
    for segment in parts {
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
    pub(super) fn rust_source(
        &self,
        file: usize,
        source: &str,
        paths: &HashMap<PathBuf, usize>,
    ) -> Option<usize> {
        let module = &self.files[file];
        let head = source.split("::").next()?;
        if !matches!(head, "crate" | "super" | "self") {
            if let Some((src, key)) = module.imports.get(head) {
                return rust_module(
                    &module.path,
                    &format!("{src}::{key}{}", &source[head.len()..]),
                    paths,
                );
            }
            if module.globs == ["super::*"] && !module.children.iter().any(|s| s == head) {
                return self.rust_source(rust_module(&module.path, "super", paths)?, source, paths);
            }
        }
        if module.children.iter().any(|child| child == head) && !module.imports.contains_key(head) {
            rust_module(&module.path, &format!("self::{source}"), paths)
        } else {
            rust_module(&module.path, source, paths)
        }
    }
    fn method_owner(&self, id: Id) -> &str {
        self.files[id.0]
            .facts
            .as_ref()
            .and_then(|facts| facts.generic_owners.get(&id.1))
            .map(String::as_str)
            .unwrap_or(&self.function(id).owner)
    }
    pub(super) fn rust_method(
        &self,
        file: usize,
        owner: &str,
        candidates: &[Id],
        paths: &HashMap<PathBuf, usize>,
    ) -> Option<Id> {
        let (file, name) = match owner.rsplit_once("::") {
            Some((source, name)) => (self.rust_source(file, source, paths)?, name),
            None => (file, owner),
        };
        let origin = self.rust_type(file, name, paths)?;
        single(candidates.iter().copied().filter(|&id| {
            let method = self.function(id);
            !method.owner.is_empty()
                && language(&self.files[id.0].path) == Some("rust")
                && self.rust_type(id.0, self.method_owner(id), paths) == Some(origin)
        }))
    }

    pub(super) fn rust_binding(
        &self,
        mut file: usize,
        qualifier: Option<&str>,
        name: &str,
        paths: &HashMap<PathBuf, usize>,
    ) -> Option<Id> {
        let (head, suffix) = qualifier
            .map(|q| q.split_once("::").unwrap_or((q, "")))
            .unwrap_or((name, ""));
        loop {
            let module = &self.files[file];
            if module.incomplete {
                return None;
            }
            if let Some((src, key)) = module.imports.get(head) {
                if qualifier.is_none() {
                    return self.imported(file, src, key, paths);
                }
                let mut path = format!("{src}::{key}");
                if !suffix.is_empty() {
                    path.push_str("::");
                    path.push_str(suffix);
                }
                return self.imported(file, &path, name, paths);
            }
            if let Some(path) = qualifier
                && module.children.iter().any(|child| child == head)
            {
                return self.imported(file, &format!("self::{path}"), name, paths);
            }
            if module.globs.len() != 1 || module.globs[0] != "super::*" {
                return None;
            }
            let parent = rust_module(&module.path, "super", paths)?;
            let outer = &self.files[parent];
            if outer.incomplete {
                return None;
            }
            if qualifier.is_none()
                && outer
                    .functions
                    .iter()
                    .any(|f| f.name == name && f.owner.is_empty())
            {
                return self.imported(file, "super", name, paths);
            }
            file = parent;
        }
    }

    // Multiple impl blocks can share a type through an import or a parent
    // glob. Require both sides to reach the same declaration across files.
    pub(super) fn rust_type<'a>(
        &'a self,
        mut file: usize,
        mut name: &'a str,
        paths: &HashMap<PathBuf, usize>,
    ) -> Option<(usize, &'a str)> {
        let mut seen = std::collections::HashSet::new();
        while seen.insert((file, name)) {
            let module = &self.files[file];
            if module.incomplete {
                return None;
            }
            let mut declarations = module.relations.iter().filter(|r| {
                r.symbol == name && matches!(r.kind.as_str(), "struct" | "enum" | "trait")
            });
            if declarations.next().is_some() {
                return declarations.next().is_none().then_some((file, name));
            }
            if let Some((source, original)) = module.imports.get(name) {
                file = self.rust_source(file, source, paths)?;
                name = original;
            } else if module.globs.len() == 1 && module.globs[0] == "super::*" {
                file = rust_module(&module.path, "super", paths)?;
            } else {
                return None;
            }
        }
        None
    }
}

use super::inference::{Rules, Ty};

pub(super) struct RustRules<'a> {
    pub graph: &'a Graph,
    pub paths: &'a HashMap<PathBuf, usize>,
    pub names: &'a HashMap<String, Vec<Id>>,
}
impl RustRules<'_> {
    fn standard(&self, ty: &Ty) -> bool {
        if ty.0.contains("::") {
            return matches!(
                ty.0.split("::").next(),
                Some("std" | "core" | "alloc" | "tauri")
            );
        }
        let module = &self.graph.files[ty.2];
        if let Some((path, key)) = module.imports.get(&ty.0) {
            return key == &ty.0
                && matches!(
                    path.split("::").next(),
                    Some("std" | "core" | "alloc" | "tauri")
                );
        }
        !module.relations.iter().any(|r| {
            r.symbol == ty.0 && matches!(r.kind.as_str(), "struct" | "type" | "enum" | "trait")
        })
    }
}
impl Rules for RustRules<'_> {
    fn declaration(&self, ty: &Ty) -> Option<(usize, String)> {
        let (file, name) = match ty.0.rsplit_once("::") {
            Some((path, name)) => (self.graph.rust_source(ty.2, path, self.paths)?, name),
            None => (ty.2, ty.0.as_str()),
        };
        let (file, name) = self.graph.rust_type(file, name, self.paths)?;
        Some((file, name.to_owned()))
    }
    fn method(&self, ty: &Ty, name: &str) -> Option<Id> {
        let candidates = self.names.get(name)?;
        let ty = self.deref(ty);
        let (file, owner) = self.declaration(ty)?;
        // A trait object can point to its declared default body. Never
        // choose a concrete implementation from the list of implementors.
        single(candidates.iter().copied().filter(|&id| {
            let label = self.graph.method_owner(id);
            if label.is_empty() || language(&self.graph.files[id.0].path) != Some("rust") {
                return false;
            }
            self.graph.rust_type(id.0, label, self.paths) == Some((file, owner.as_str()))
        }))
    }
    fn deref<'a>(&self, mut ty: &'a Ty) -> &'a Ty {
        while matches!(
            ty.head(),
            "Arc" | "Rc" | "Box" | "State" | "MutexGuard" | "RwLockReadGuard" | "RwLockWriteGuard"
        ) && self.standard(ty)
            && let Some(inner) = ty.1.first()
        {
            ty = inner;
        }
        ty
    }
    fn project(&self, ty: &Ty, operation: &str) -> Option<Ty> {
        if operation == "then" {
            return Some(Ty("std::option::Option".into(), vec![ty.clone()], ty.2));
        }
        let base = self.deref(ty);
        if !self.standard(base) {
            return None;
        }
        match (base.head(), operation) {
            ("Vec" | "[]" | "<iter>", "for")
            | ("Option" | "Result" | "<iter>", "map" | "filter")
            | ("Option", "is_some_and")
            | ("<iter>", "find" | "filter_map") => base.1.first().cloned(),
            _ => None,
        }
    }
    fn propagate(&self, ty: &Ty) -> Option<Ty> {
        (matches!(ty.head(), "Result" | "Option") && self.standard(ty))
            .then(|| ty.1.first().cloned())
            .flatten()
    }
    fn intrinsic(
        &self,
        file: usize,
        call: &Call,
        object: Option<&Ty>,
        argument: Option<Ty>,
    ) -> Option<Ty> {
        let name = call.name.as_str();
        let Some(obj) = object else {
            let wrapper = match (&call.receiver, name) {
                (Receiver::Named(owner), "new")
                    if matches!(
                        owner.rsplit("::").next()?,
                        "Box" | "Arc" | "Rc" | "Mutex" | "RwLock"
                    ) =>
                {
                    owner.as_str()
                }
                (Receiver::Local, "Some") => "Option",
                (Receiver::Local, "Ok") => "Result",
                _ => return None,
            };
            let ty = Ty(wrapper.into(), vec![argument?], file);
            return self.standard(&ty).then_some(ty);
        };
        let base = self.deref(obj);
        if !self.standard(base) {
            return None;
        }
        match (base.head(), name) {
            ("Vec" | "[]", "iter" | "iter_mut" | "into_iter") => {
                Some(Ty("<iter>".into(), vec![base.1.first()?.clone()], file))
            }
            ("<iter>", "rev" | "filter" | "into_iter") => Some(base.clone()),
            ("<iter>", "find" | "next") | ("Result", "ok") | ("Option", "filter") => Some(Ty(
                "std::option::Option".into(),
                vec![base.1.first()?.clone()],
                file,
            )),
            ("Option", "ok_or" | "ok_or_else") => Some(Ty(
                "std::result::Result".into(),
                vec![base.1.first()?.clone()],
                file,
            )),
            ("Result" | "Option", "unwrap" | "expect") => self.propagate(base),
            ("Result", "map_err") => {
                Some(Ty(base.0.clone(), vec![base.1.first()?.clone()], base.2))
            }
            ("Mutex", "lock") | ("RwLock", "read" | "write") => {
                let guard = match name {
                    "lock" => "MutexGuard",
                    "read" => "RwLockReadGuard",
                    _ => "RwLockWriteGuard",
                };
                Some(Ty(
                    "std::result::Result".into(),
                    vec![Ty(
                        format!("std::sync::{guard}"),
                        vec![base.1.first()?.clone()],
                        file,
                    )],
                    file,
                ))
            }
            ("Option", "as_ref" | "as_mut") => Some(base.clone()),
            ("Vec", "first" | "last" | "get") => Some(Ty(
                "std::option::Option".into(),
                vec![base.1.first()?.clone()],
                file,
            )),
            _ => None,
        }
    }
}
