//! Bounded dependency summaries for Dart syntax mode.
use super::*;
use codegraph_model::dart::{External, Parameter};
use inference::{Expr, Ty};
use std::{
    collections::{BTreeSet, HashSet},
    path::Path,
};
mod packages;
mod signatures;
use packages::Packages;
pub use packages::manifest_stamp;
type Symbols = BTreeMap<String, External>;
pub(super) type Api = BTreeMap<String, Symbols>;

fn manifest(g: &Graph, path: &Path) -> Option<PathBuf> {
    path.parent()?
        .ancestors()
        .map(|p| p.join("pubspec.yaml"))
        .find(|p| g.configs.contains_key(p))
}

/// A package owns one summary, shared by every file in its library namespace.
pub(super) fn summaries(g: &Graph) -> Vec<Option<&Api>> {
    let by_package: HashMap<_, _> = g
        .files
        .iter()
        .filter_map(|m| {
            let api = &m.language.dart_scope.as_ref()?.external;
            if api.is_empty() {
                return None;
            }
            Some((manifest(g, &m.path)?, api))
        })
        .collect();
    g.files
        .iter()
        .map(|m| {
            if by_package.is_empty() || m.language.dart_scope.is_none() {
                return None;
            }
            by_package.get(&manifest(g, &m.path)?).copied()
        })
        .collect()
}
#[derive(Default)]
struct Unit {
    exports: Vec<(String, String)>,
    symbols: Symbols,
}

fn resolve_uri(base: &str, target: &str) -> Option<String> {
    if target == "dart:ui" {
        return Some("package:sky_engine/ui/ui.dart".into());
    }
    if target.starts_with("package:") {
        return Some(target.into());
    }
    let (package, rel) = base.split_once('/')?;
    let path = indexed_path(&Path::new(rel).parent()?.join(target))?;
    Some(format!("{package}/{}", path.to_str()?))
}

fn requested(m: &Module, wanted: &mut BTreeSet<String>) {
    let Some(facts) = m.facts.as_ref() else {
        return;
    };
    wanted.extend(
        facts
            .extensions
            .values()
            .filter_map(|s| s.rsplit('.').next().map(str::to_owned)),
    );
    let sites: HashSet<_> = facts
        .expressions
        .iter()
        .filter_map(|e| {
            let Expr::Callback { call, .. } = e else {
                return None;
            };
            let Expr::Invoke { site, .. } = facts.expressions.get(*call as usize)? else {
                return None;
            };
            Some(*site)
        })
        .collect();
    for call in m.functions.iter().flat_map(|f| &f.calls) {
        if sites.contains(&(call.line, call.col))
            && matches!(call.receiver, Receiver::Local | Receiver::Named(_))
        {
            wanted.insert(call.name.clone());
        }
    }
}

fn relevant(text: &str, wanted: &BTreeSet<String>) -> bool {
    text.lines().any(|l| {
        let line = l.trim_start();
        if line.starts_with("export ") || line.starts_with("part ") {
            return true;
        }
        if line.starts_with('/') {
            return false;
        }
        // A fast negative filter. Only the AST can supply positive type evidence.
        if let Some((_, decl)) = line.split_once("class ") {
            return decl
                .split([' ', '<', '(', '{'])
                .next()
                .is_some_and(|name| wanted.contains(name));
        }
        if l != line {
            return false;
        }
        let Some((head, _)) = line.split_once(['(', '<']) else {
            return false;
        };
        head.split_whitespace()
            .next_back()
            .is_some_and(|word| wanted.contains(word))
    })
}

fn lookup(
    packages: &Packages,
    uris: &BTreeSet<String>,
    wanted: &BTreeSet<String>,
) -> BTreeMap<String, Symbols> {
    let mut parser = tree_sitter::Parser::new();
    if parser
        .set_language(&tree_sitter_dart::LANGUAGE.into())
        .is_err()
    {
        return BTreeMap::new();
    }
    let mut queue: Vec<_> = uris.iter().filter_map(|u| resolve_uri("", u)).collect();
    let mut seen = HashSet::new();
    let mut units = HashMap::new();
    let mut budget = 32usize << 20;
    while let Some(uri) = queue.pop() {
        if !seen.insert(uri.clone()) {
            continue;
        }
        if seen.len() > 2048 {
            return BTreeMap::new();
        }
        let Some(text) = packages.read(&uri) else {
            continue;
        };
        let Some(left) = budget.checked_sub(text.len()) else {
            return BTreeMap::new();
        };
        budget = left;
        if !relevant(&text, wanted) {
            continue;
        }
        let Some(tree) = parser.parse(&text, None) else {
            continue;
        };
        let unit = signatures::parse(&text, tree.root_node(), &uri, wanted, &packages.name);
        queue.extend(unit.exports.iter().map(|(link, _)| link.clone()));
        units.insert(uri, unit);
    }
    let mut result = BTreeMap::new();
    for original in uris {
        let Some(start) = resolve_uri("", original) else {
            continue;
        };
        let mut symbols = Symbols::new();
        for name in wanted {
            let mut stack = vec![&start];
            let mut visited = HashSet::new();
            while let Some(uri) = stack.pop() {
                if !visited.insert(uri) {
                    continue;
                }
                let Some(unit) = units.get(uri) else { continue };
                if let Some(symbol) = unit.symbols.get(name) {
                    if symbols.get(name).is_some_and(|v| v != symbol) {
                        symbols.remove(name);
                        break;
                    }
                    symbols.insert(name.clone(), symbol.clone());
                } else {
                    stack.extend(
                        unit.exports
                            .iter()
                            .filter(|(_, spec)| visible(spec, name))
                            .map(|(u, _)| u),
                    );
                }
            }
        }
        if !symbols.is_empty() {
            result.insert(original.clone(), symbols);
        }
    }
    result
}

pub fn dependencies(root: &Path, g: &mut Graph) -> BTreeSet<PathBuf> {
    let mut derived = BTreeSet::new();
    let mut groups = BTreeMap::<_, Vec<usize>>::new();
    for (i, m) in g.files.iter_mut().enumerate() {
        let Some(scope) = m.language.dart_scope.as_mut() else {
            continue;
        };
        scope.external.clear();
        if let Some(path) = m
            .path
            .ancestors()
            .skip(1)
            .map(|p| p.join("pubspec.yaml"))
            .find(|p| g.configs.contains_key(p))
        {
            groups.entry(path).or_default().push(i);
        }
    }
    for (file, files) in groups {
        let Some(packages) = Packages::load(root, &file, &mut Default::default()) else {
            continue;
        };
        let mut wanted = BTreeSet::new();
        let mut uris = BTreeSet::new();
        for &i in &files {
            let m = &g.files[i];
            requested(m, &mut wanted);
            uris.extend(
                m.language
                    .dart_imports
                    .iter()
                    .map(|i| i.uri.clone())
                    .filter(|u| u.starts_with("package:") || u == "dart:ui"),
            );
        }
        // Keep one stable owner. An edit in another file can change the set
        // of requested symbols, so this module must also be in the overlay.
        let owner = *files.iter().min_by_key(|&&i| &g.files[i].path).unwrap();
        let m = &mut g.files[owner];
        derived.insert(m.path.clone());
        if !wanted.is_empty()
            && wanted.len() <= 1024
            && uris.len() <= 2048
            && let Some(scope) = m.language.dart_scope.as_mut()
        {
            scope.external = lookup(&packages, &uris, &wanted);
        }
    }
    derived
}

impl flow::DartRules<'_> {
    // Follow local barrels as well as package exports. Compare declaring libraries,
    // never just the spelling of a class or the import prefix.
    pub(super) fn external(&self, file: usize, label: &str) -> Option<&External> {
        let symbols = self.apis[file]?;
        let (alias, name) = label.split_once('.').unwrap_or(("", label));
        let lib = library_id(self.graph, file, self.paths);
        let mut stack = vec![lib];
        let mut visited = HashSet::new();
        let mut found = None;
        while let Some(i) = stack.pop() {
            if !visited.insert(i) {
                continue;
            }
            let m = &self.graph.files[i];
            for v in &m.language.dart_imports {
                if !(if i == lib {
                    v.spec.starts_with("import_specification ") && v.alias == alias
                } else {
                    v.spec.starts_with("library_export ")
                }) || !visible(&v.spec, name)
                {
                    continue;
                }
                if let Some(&j) = v.path.as_ref().and_then(|p| self.paths.get(p)) {
                    stack.push(j);
                } else if let Some(api) = symbols.get(&v.uri).and_then(|s| s.get(name)) {
                    if found.is_some_and(|old| old != api) {
                        return None;
                    }
                    found = Some(api);
                }
            }
        }
        found
    }
    pub(super) fn external_callback(
        &self,
        file: usize,
        call: &Call,
        types: &[Ty],
        pos: (usize, usize),
    ) -> Option<Ty> {
        let label = match &call.receiver {
            Receiver::Local => call.name.clone(),
            Receiver::Named(alias) => format!("{alias}.{}", call.name),
            _ => return None,
        };
        let External::Function { callbacks, .. } = self.external(file, &label)? else {
            return None;
        };
        match callbacks.iter().find(|(i, _)| *i == pos.0)?.1.get(pos.1)? {
            Parameter::Generic(i) => types
                .get(*i)?
                .instantiate(file, &Default::default(), &mut 64),
            Parameter::Declared { library, name } => {
                let (key, path) = library.strip_prefix("package:")?.split_once('/')?;
                let root = self.graph.files[file]
                    .path
                    .parent()?
                    .ancestors()
                    .find(|p| self.graph.configs.contains_key(&p.join("pubspec.yaml")))?;
                if self.graph.configs[&root.join("pubspec.yaml")]
                    .dart_package
                    .as_deref()
                    != Some(key)
                {
                    return None;
                }
                let target = indexed_path(Path::new(path))?;
                let lib = *self.paths.get(&root.join("lib").join(target))?;
                let origin = single(libraries::symbols(self.graph, lib, name).iter().copied())?;
                Some(Ty::named(name).with_origin(origin))
            }
            Parameter::Unknown => None,
        }
    }
}
