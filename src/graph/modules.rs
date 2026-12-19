//! Snapshot-local namespace table. Frontends choose roots, edges, and import
//! syntax. A name never resolves by the order in which files were visited.
use super::*;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Symbol {
    Module(usize),
    Function(Id),
    Type(usize, usize),
    Alias(usize, usize),
    Ambiguous,
}

#[derive(Default)]
pub(super) struct Scope {
    pub root: Option<usize>,
    // A shared file can have a stable namespace without a unique crate root.
    pub shared: bool,
    pub parent: Option<usize>,
    names: [HashMap<String, Symbol>; 2],
}

impl Scope {
    pub fn bind(&mut self, name: &str, target: Symbol) -> bool {
        self.insert(
            usize::from(matches!(target, Symbol::Function(_))),
            name,
            target,
        )
    }
    fn insert(&mut self, space: usize, name: &str, target: Symbol) -> bool {
        if let Some(old) = self.names[space].get_mut(name) {
            if *old == target || *old == Symbol::Ambiguous {
                return false;
            }
            *old = Symbol::Ambiguous;
        } else {
            self.names[space].insert(name.into(), target);
        }
        true
    }
}

#[derive(Default)]
pub(super) struct Modules(Vec<Scope>);
// Build only for languages with a registered project model. The table is
// released after linking. A module ID is meaningful only in this snapshot.
pub(super) fn link(g: &Graph, paths: &HashMap<PathBuf, usize>) -> Modules {
    let mut modules = Modules::default();
    rust::package::register(g, paths, &mut modules);
    modules
}
impl Modules {
    pub fn reserve_files(&mut self, count: usize) {
        self.0.resize_with(count, Scope::default)
    }
    pub fn scope(&self, file: usize) -> Option<&Scope> {
        self.0.get(file).filter(|s| s.root.is_some() || s.shared)
    }
    pub fn define(&mut self, file: usize) -> &mut Scope {
        &mut self.0[file]
    }
    pub fn get(&self, file: usize, name: &str) -> Option<Symbol> {
        self.scope(file)?.names[0].get(name).copied()
    }
    pub fn child(&self, file: usize, name: &str) -> Option<usize> {
        match self.get(file, name)? {
            Symbol::Module(i) => Some(i),
            _ => None,
        }
    }

    pub fn value(&self, file: usize, name: &str) -> Option<Symbol> {
        self.scope(file)?.names[1].get(name).copied()
    }
    // Propagate aliases and wildcard imports separately in type and value
    // namespaces. Local names shadow globs. Repeated identical imports agree.
    pub fn imports(
        &mut self,
        g: &Graph,
        lang: &str,
        resolve: fn(&Self, usize, &str) -> Option<usize>,
    ) {
        let locals: Vec<_> = self
            .0
            .iter()
            .map(|s| {
                s.names.each_ref().map(|names| {
                    names
                        .keys()
                        .cloned()
                        .collect::<std::collections::HashSet<_>>()
                })
            })
            .collect();
        for _ in 0..=g.files.len().min(64) {
            let mut changed = false;
            for (i, m) in g.files.iter().enumerate() {
                if self.scope(i).is_none() || language(&m.path) != Some(lang) {
                    continue;
                }
                for (alias, (src, key)) in &m.imports {
                    let Some(j) = resolve(self, i, src) else {
                        continue;
                    };
                    for space in 0..2 {
                        if let Some(&sym) = self.0[j].names[space].get(key) {
                            changed |= self.0[i].insert(space, alias, sym);
                        }
                    }
                }
                if m.globs.is_empty() {
                    continue;
                }
                let Some(sources) = m
                    .globs
                    .iter()
                    .map(|s| resolve(self, i, s))
                    .collect::<Option<Vec<_>>>()
                else {
                    continue;
                };
                for j in sources {
                    if i == j {
                        continue;
                    }
                    let (left, right) = self.0.split_at_mut(i.max(j));
                    let (dest, src) = if i < j {
                        (&mut left[i], &right[0])
                    } else {
                        (&mut right[0], &left[j])
                    };
                    for (space, names) in src.names.iter().enumerate() {
                        for (name, &sym) in names {
                            if !locals[i][space].contains(name) && !m.imports.contains_key(name) {
                                changed |= dest.insert(space, name, sym);
                            }
                        }
                    }
                }
            }
            if !changed {
                break;
            }
        }
    }
}
