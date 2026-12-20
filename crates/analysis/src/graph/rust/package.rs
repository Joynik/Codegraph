use super::*;
use crate::graph::modules::{Modules, Symbol};
use codegraph_project::cargo::{Manifest, Package};
fn module_path(table: &Modules, mut i: usize, path: &str) -> Option<usize> {
    for (pos, part) in path
        .strip_suffix("::*")
        .unwrap_or(path)
        .split("::")
        .enumerate()
    {
        i = match part {
            "crate" => table.scope(i)?.root?,
            "super" => table.scope(i)?.parent?,
            "self" => i,
            other if pos == 0 => table.child(i, other).or_else(|| table.external(i, other))?,
            other => table.child(i, other)?,
        }
    }
    Some(i)
}

pub(in crate::graph) fn register(g: &Graph, paths: &HashMap<PathBuf, usize>, table: &mut Modules) {
    if !g.configs.values().any(|c| c.package.is_some()) {
        return;
    }
    table.reserve_files(g.files.len());
    let mut pending = vec![];
    for (i, m) in g.files.iter().enumerate() {
        if language(&m.path) != Some("rust") {
            continue;
        }
        let Some((dir, pkg)) = m.path.ancestors().skip(1).find_map(|dir| {
            Some((
                dir,
                g.configs.get(&dir.join("Cargo.toml"))?.package.as_ref()?,
            ))
        }) else {
            continue;
        };
        let Ok(relative) = m.path.strip_prefix(dir) else {
            continue;
        };
        let library = pkg
            .library
            .as_ref()
            .and_then(|(name, p)| Some((name, *paths.get(&dir.join(p))?)));
        if pkg.name.is_empty() {
            continue;
        }
        let (bin, dev) = pkg.automatic(relative);
        let development = dev || pkg.dev_roots.iter().any(|p| p == relative);
        if bin
            || development
            || pkg.roots.iter().any(|p| p == relative)
            || library.is_some_and(|(_, id)| id == i)
        {
            let extra = pkg
                .development
                .iter()
                .filter(|(name, _)| development && !pkg.dependencies.contains_key(*name));
            for (alias, dep) in pkg.dependencies.iter().chain(extra) {
                let resolved = if dep.inherited {
                    dir.ancestors()
                        .find_map(|base| {
                            Some((
                                base,
                                g.configs
                                    .get(&base.join("Cargo.toml"))?
                                    .package
                                    .as_ref()?
                                    .workspace
                                    .as_ref()?,
                            ))
                        })
                        .and_then(|(base, table)| Some((base, table.get(alias)?)))
                } else {
                    Some((dir, dep))
                };
                let Some((base, dep)) = resolved else {
                    continue;
                };
                let Some(target) = dep.path.as_ref().and_then(|p| indexed_path(&base.join(p)))
                else {
                    continue;
                };
                if let Some(other) = g
                    .configs
                    .get(&target.join("Cargo.toml"))
                    .and_then(|c| c.package.as_ref())
                    && other.name == dep.package
                    && let Some((lib, path)) = &other.library
                    && let Some(&dest) = paths.get(&target.join(path))
                {
                    let name = if alias == &dep.package {
                        lib.clone()
                    } else {
                        alias.replace('-', "_")
                    };
                    table.define(i).externals.insert(name, dest);
                }
            }
            pending.push((i, i, None, library));
        }
    }
    // Track ownership through declared modules, not directory proximity.
    let mut owned = vec![false; g.files.len()];
    let mut visited = std::collections::HashSet::new();
    while let Some((i, root, parent, library)) = pending.pop() {
        if !visited.insert((i, root)) {
            continue;
        }
        let m = &g.files[i];
        if m.incomplete {
            continue;
        }
        let shared = std::mem::replace(&mut owned[i], true);
        if shared {
            table.intersect_externals(i, root);
        }
        let scope = table.define(i);
        if shared {
            scope.shared = true;
            scope.root = None;
            if scope.parent != parent {
                scope.parent = None;
            }
        } else {
            scope.root = Some(root);
            scope.parent = parent;
        }
        if let Some((name, id)) = library
            && id != root
            && !m.children.contains(name)
            && !m.imports.contains_key(name)
        {
            scope.bind(name, Symbol::Module(id));
        }
        let dir = if i == root || m.path.ends_with("mod.rs") {
            m.path.parent().unwrap_or(Path::new("")).to_owned()
        } else {
            m.path.with_extension("")
        };
        for child in &m.children {
            let base = dir.join(child);
            // A path attribute selects an already indexed source, never a filesystem read.
            let target = if let Some(path) = m.child_paths.get(child) {
                m.path
                    .parent()
                    .and_then(|dir| paths.get(&indexed_path(&dir.join(path))?).copied())
            } else {
                single(
                    [base.with_extension("rs"), base.join("mod.rs")]
                        .into_iter()
                        .filter_map(|p| paths.get(&p).copied()),
                )
            };
            if let Some(j) = target.filter(|j| language(&g.files[*j].path) == Some("rust")) {
                scope.bind(child, Symbol::Module(j));
                pending.push((j, root, Some(i), library));
            }
        }
        if shared {
            continue;
        }
        let nested = table.nested(i, &m.inline);
        let namespace = |at| {
            m.inline
                .iter()
                .rposition(|s| s.contains(at))
                .map_or(i, |j| nested[j])
        };
        for (j, r) in m.relations.iter().enumerate() {
            let scope = table.define(namespace((r.line, r.column)));
            if matches!(r.kind.as_str(), "struct" | "enum" | "trait") {
                scope.bind(&r.symbol, Symbol::Type(i, j));
            } else if r.kind == "type"
                && m.facts
                    .as_ref()
                    .is_some_and(|facts| facts.aliases.contains_key(&r.symbol))
            {
                scope.bind(&r.symbol, Symbol::Alias(i, j));
            }
        }
        for (j, f) in m.functions.iter().enumerate() {
            if f.parent.is_none() && f.owner.is_empty() {
                table
                    .define(namespace((f.line, f.col)))
                    .bind(&f.name, Symbol::Function((i, j)));
            }
        }
    }
    table.imports(g, |p| language(p) == Some("rust"), module_path);
}

pub trait CargoLookup: Sized {
    fn active_rust_definition(&self, ids: impl Iterator<Item = Id>) -> Option<Id>;
    fn scoped_module(&self, file: usize, path: &str) -> Option<usize>;
}
impl CargoLookup for Graph {
    // Only choose between competing definitions. Retain the complete graph for
    // single definitions behind optional features, including inactive targets.
    fn active_rust_definition(&self, ids: impl Iterator<Item = Id>) -> Option<Id> {
        let mut selected = None;
        for id in ids {
            let module = &self.files[id.0];
            let condition = module.facts.as_ref()?.conditions.get(&id.1)?;
            let active = condition.evaluate(&|key, value| match key {
                "target_os" => Some(value == std::env::consts::OS),
                "feature" => module
                    .path
                    .ancestors()
                    .skip(1)
                    .find_map(|dir| self.configs.get(&dir.join("Cargo.toml"))?.package.as_ref())?
                    .features
                    .get(value)
                    .copied(),
                _ => None,
            })?;
            if active && selected.replace(id).is_some() {
                return None;
            }
        }
        selected
    }

    fn scoped_module(&self, file: usize, path: &str) -> Option<usize> {
        module_path(&self.modules, file, path)
    }
}
