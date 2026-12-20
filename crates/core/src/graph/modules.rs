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
    inline: Option<(usize, usize)>,
    pub root: Option<usize>,
    // A shared file can have a stable namespace without a unique crate root.
    pub shared: bool,
    pub parent: Option<usize>,
    pub externals: HashMap<String, usize>,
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

#[derive(Serialize, Deserialize, Clone)]
pub(super) struct Namespace {
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub imports: BTreeMap<String, (String, String)>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub globs: Vec<String>,
    pub name: String,
    pub start: (usize, usize),
    pub end: (usize, usize),
}
impl Namespace {
    pub fn contains(&self, at: (usize, usize)) -> bool {
        self.start <= at && at < self.end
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
    pub fn nested(&mut self, file: usize, items: &[Namespace]) -> Vec<usize> {
        let mut scopes = Vec::new();
        for (i, item) in items.iter().enumerate() {
            let parent = items[..i]
                .iter()
                .rposition(|s| s.contains(item.start))
                .map_or(file, |j| scopes[j]);
            let id = self.0.len();
            self.0.push(Scope {
                inline: Some((file, i)),
                parent: Some(parent),
                root: self.0[file].root,
                shared: self.0[file].shared,
                ..Default::default()
            });
            self.0[parent].bind(&item.name, Symbol::Module(id));
            scopes.push(id);
        }
        scopes
    }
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
    // A shared source can name dependencies common to all its compilation roots.
    pub fn intersect_externals(&mut self, file: usize, root: usize) {
        let mut visible = self.0[file]
            .root
            .map(|id| self.0[id].externals.clone())
            .unwrap_or_else(|| std::mem::take(&mut self.0[file].externals));
        visible.retain(|name, id| self.0[root].externals.get(name) == Some(id));
        self.0[file].externals = visible;
    }
    pub fn external(&self, file: usize, name: &str) -> Option<usize> {
        if self.get(file, name).is_some() {
            return None;
        }
        let scope = self.scope(file)?;
        let scope = if let Some((source, _)) = scope.inline {
            self.scope(source)?
        } else {
            scope
        };
        let root = scope.root.map_or(scope, |id| &self.0[id]);
        root.externals.get(name).copied()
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
        let inputs = self
            .0
            .iter()
            .enumerate()
            .filter_map(|(i, s)| {
                self.scope(i)?;
                let (imports, globs) = if let Some((file, j)) = s.inline {
                    let m = &g.files[file].inline[j];
                    (&m.imports, &m.globs)
                } else {
                    let m = g.files.get(i)?;
                    if language(&m.path) != Some(lang) {
                        return None;
                    }
                    (&m.imports, &m.globs)
                };
                (!imports.is_empty() || !globs.is_empty()).then_some((i, imports, globs))
            })
            .collect::<Vec<_>>();
        for _ in 0..=inputs.len().min(64) {
            let mut changed = false;
            for &(i, imports, globs) in &inputs {
                for (alias, (src, key)) in imports {
                    // A bare module rename can name a dependency. An explicitly
                    // relative path must remain local to the declaring namespace.
                    let j = if src.is_empty() {
                        if let Some(root) = resolve(self, i, key) {
                            changed |= self.0[i].bind(alias, Symbol::Module(root));
                            continue;
                        }
                        i
                    } else if let Some(j) = resolve(self, i, src) {
                        j
                    } else {
                        continue;
                    };
                    for space in 0..2 {
                        if let Some(&sym) = self.0[j].names[space].get(key) {
                            changed |= self.0[i].insert(space, alias, sym);
                        }
                    }
                }
                if globs.is_empty() {
                    continue;
                }
                let Some(sources) = globs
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
                            if !locals[i][space].contains(name) && !imports.contains_key(name) {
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
