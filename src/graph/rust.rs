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
        if matches!(module.path.file_name()?.to_str()?, "lib.rs" | "main.rs")
            && module.children.iter().any(|child| child == head)
        {
            rust_module(&module.path, &format!("self::{source}"), paths)
        } else {
            rust_module(&module.path, source, paths)
        }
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
                && self.rust_type(id.0, &method.owner, paths) == Some(origin)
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
