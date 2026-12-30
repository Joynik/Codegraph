//! Bounded dependency summaries for Dart syntax mode.
use super::*;
use codegraph_model::dart::{External, Parameter};
use inference::{Expr, Ty};
use std::{
    collections::{BTreeSet, HashSet},
    hash::{DefaultHasher, Hash, Hasher},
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
pub(super) struct Summaries<'a> {
    by_file: Vec<Option<&'a Api>>,
    names: HashSet<&'a str>,
    resolved: std::cell::RefCell<HashMap<(usize, String), Option<&'a External>>>,
}

pub(super) fn summaries(g: &Graph) -> Summaries<'_> {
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
    let names = by_package
        .values()
        .flat_map(|api| api.values())
        .flat_map(|s| s.keys().map(String::as_str))
        .collect();
    let by_file = g
        .files
        .iter()
        .map(|m| {
            if by_package.is_empty() || m.language.dart_scope.is_none() {
                return None;
            }
            by_package.get(&manifest(g, &m.path)?).copied()
        })
        .collect();
    Summaries {
        by_file,
        names,
        resolved: Default::default(),
    }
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

// An empty owner denotes an intermediate or inferred receiver.
type Steps = BTreeMap<String, BTreeSet<String>>;
fn requested(m: &Module, wanted: &mut BTreeSet<String>, steps: &mut Steps, extensions: bool) {
    let Some(facts) = m.facts.as_ref() else {
        return;
    };
    wanted.extend(
        facts
            .extensions
            .values()
            .filter_map(|s| s.rsplit('.').next().map(str::to_owned)),
    );
    let named = facts
        .expressions
        .iter()
        .any(|e| matches!(e, Expr::NamedCallback { .. }));
    // An external generic superclass or method can supply a local receiver.
    for t in facts
        .field_bases
        .values()
        .chain(facts.returns.values().filter(|_| named).map(|s| &s.output))
        .chain(facts.expressions.iter().filter_map(|e| {
            if let Expr::Known(t) = e {
                Some(t)
            } else {
                None
            }
        }))
    {
        if !t.1.is_empty()
            && let Some(name) =
                t.0.rsplit('.')
                    .next()
                    .filter(|s| s.starts_with(char::is_uppercase))
            && !matches!(
                name,
                "Iterable" | "Map" | "Set" | "List" | "Future" | "Function" | "Stream" | "FutureOr"
            )
        {
            wanted.insert(name.to_owned());
        }
    }
    // Request intermediate method results consumed by a collection operation.
    if extensions {
        let sites: HashSet<_> = facts
            .expressions
            .iter()
            .filter_map(|e| {
                let Expr::Project(k, op) = e else { return None };
                if op != "element" {
                    return None;
                }
                let Expr::Invoke { site, .. } = facts.expressions.get(*k as usize)? else {
                    return None;
                };
                Some(*site)
            })
            .collect();
        for call in m.functions.iter().flat_map(|f| &f.calls) {
            if sites.contains(&(call.line, call.col)) {
                steps
                    .entry(String::new())
                    .or_default()
                    .insert(call.name.clone());
            }
        }
    }
    // A member chain may start on an SDK class with no local extension.
    for e in facts.expressions.iter().filter(|_| extensions) {
        // Only follow a result type if the program reads another member from it.
        if let Expr::Field(key, _) = e
            && let Some(Expr::Field(base, field)) = facts.expressions.get(*key as usize)
        {
            let owner = match facts.expressions.get(*base as usize) {
                Some(Expr::Known(ty)) => ty.0.rsplit('.').next().unwrap_or(""),
                _ => "",
            };
            steps
                .entry(owner.to_owned())
                .or_default()
                .insert(field.clone());
        }
        if let Expr::Field(key, _) = e
            && let Some(Expr::Known(ty)) = facts.expressions.get(*key as usize)
            && let Some(name) =
                ty.0.rsplit('.')
                    .next()
                    .filter(|n| n.starts_with(char::is_uppercase))
        {
            wanted.insert(name.to_owned());
        }
    }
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

// Both the fast filter and later superclass lookup must accept Dart whitespace,
// including a line break between the keyword and the class name.
fn class_names(text: &str) -> impl Iterator<Item = &str> {
    text.match_indices("class").filter_map(|(i, keyword)| {
        let rest = &text[i + keyword.len()..];
        if !rest.starts_with(char::is_whitespace) {
            return None;
        }
        rest.trim_start()
            .split(|c: char| c.is_whitespace() || matches!(c, '<' | '(' | '{' | '/'))
            .next()
    })
}

// Parse just the directive prefix of a barrel when none of the requested
// declarations occurs in it. Multiline directives conservatively keep the file.
fn relevant(text: &str, wanted: &BTreeSet<String>) -> usize {
    if class_names(text).any(|name| name.is_empty() || wanted.contains(name)) {
        return text.len();
    }
    let mut end = 0;
    let mut offset = 0;
    let found = text.split_inclusive('\n').any(|l| {
        offset += l.len();
        let line = l.trim_start();
        if line.starts_with("export ")
            || (line.starts_with("part ") && !line.starts_with("part of "))
        {
            if !line.trim_end().ends_with(';') {
                return true;
            }
            end = offset;
            return false;
        }
        if line.starts_with('/') {
            return false;
        }
        // A fast negative filter. Only the AST can supply positive type evidence.
        if l != line {
            return false;
        }
        let Some((head, _)) = line.split_once(['(', '<']) else {
            return false;
        };
        head.split_whitespace()
            .next_back()
            .is_some_and(|word| wanted.contains(word))
    });
    if found { text.len() } else { end }
}

fn lookup(
    packages: &Packages,
    uris: &BTreeSet<String>,
    wanted: &BTreeSet<String>,
    steps: &Steps,
) -> BTreeMap<String, Symbols> {
    let mut wanted = wanted.clone();
    let mut steps = steps.clone();
    let mut candidates = HashMap::<String, BTreeSet<String>>::new();
    let mut round = 0;
    let mut queue: Vec<_> = uris.iter().filter_map(|u| resolve_uri("", u)).collect();
    let mut seen = HashSet::new();
    let mut units = HashMap::<String, Unit>::new();
    let mut budget = 32usize << 20;
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get().min(4));
    loop {
        if queue.is_empty() {
            // Expand through the previously visited export graph only. Keep
            // the same byte budget for initial reads and deferred lookups.
            if round >= 8 {
                break;
            }
            round += 1;
            // A field can be declared on an ancestor of the receiver.
            for _ in 0..8 {
                let mut changed = false;
                for (name, symbol) in units.values().flat_map(|unit| &unit.symbols) {
                    if let External::Class {
                        base: Some(base), ..
                    } = symbol
                        && let Some(fields) = steps.get(name).cloned()
                    {
                        let dst = steps.entry(base.name.clone()).or_default();
                        let old = dst.len();
                        dst.extend(fields);
                        changed |= dst.len() != old;
                    }
                }
                if !changed {
                    break;
                }
            }
            for unit in units.values() {
                for (owner, symbol) in &unit.symbols {
                    if let External::Class { members, base, .. } = symbol {
                        if let Some(base) = base
                            && let Some(files) = candidates.remove(&base.name)
                        {
                            if wanted.len() >= 1024 {
                                return BTreeMap::new();
                            }
                            wanted.insert(base.name.clone());
                            queue.extend(files);
                        }
                        for (field, result) in members {
                            if (steps.get(owner).is_some_and(|names| names.contains(field))
                                || steps.get("").is_some_and(|names| names.contains(field)))
                                && let Some(files) = candidates.remove(result)
                            {
                                if wanted.len() >= 1024 {
                                    return BTreeMap::new();
                                }
                                wanted.insert(result.clone());
                                queue.extend(files);
                            }
                        }
                    }
                }
            }
            if queue.is_empty() {
                break;
            }
            queue.sort_unstable();
            queue.dedup();
        }
        let mut batch = Vec::new();
        for uri in queue.drain(..) {
            if round == 0 && !seen.insert(uri.clone()) {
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
            if round == 0 {
                // A text match schedules a parse. Only a class declaration in
                // the syntax tree can provide member types.
                for name in class_names(&text)
                    .filter(|s| s.starts_with(char::is_uppercase) && !wanted.contains(*s))
                {
                    candidates
                        .entry(name.to_owned())
                        .or_default()
                        .insert(uri.clone());
                }
            }
            let end = if round > 0 {
                text.len()
            } else {
                relevant(&text, &wanted)
            };
            if end > 0 {
                let mut source = text;
                source.truncate(end);
                batch.push((uri, source));
            }
        }
        if batch.is_empty() {
            // The final export wave may consist only of already visited files.
            // Still expand superclass and intermediate field requests.
            continue;
        }
        // Parse independent exports in one wave. Start the largest files
        // first and keep at most four syntax trees alive at a time.
        batch.sort_unstable_by_key(|(_, text)| text.len());
        let count = threads.min(batch.len());
        let work = std::sync::Mutex::new(batch);
        let parse = || {
            let mut parser = tree_sitter::Parser::new();
            let mut results = Vec::new();
            if parser
                .set_language(&tree_sitter_dart::LANGUAGE.into())
                .is_err()
            {
                return results;
            }
            loop {
                let Some((uri, text)) = work.lock().unwrap().pop() else {
                    break;
                };
                if let Some(tree) = parser.parse(&text, None) {
                    let unit =
                        signatures::parse(&text, tree.root_node(), &uri, &wanted, &packages.name);
                    results.push((uri, unit));
                }
            }
            results
        };
        let parsed = std::thread::scope(|scope| {
            let workers: Vec<_> = (1..count)
                .filter_map(|_| std::thread::Builder::new().spawn_scoped(scope, parse).ok())
                .collect();
            let mut results = parse();
            for worker in workers {
                results.extend(worker.join().unwrap());
            }
            results
        });
        for (uri, unit) in parsed {
            // Do not schedule a second parse when the same unit provided the superclass.
            for name in unit.symbols.keys() {
                if let Some(files) = candidates.get_mut(name) {
                    files.remove(&uri);
                }
            }
            if round == 0 {
                queue.extend(unit.exports.iter().map(|(link, _)| link.clone()));
            }
            units.insert(uri, unit);
        }
    }
    // Propagate only declarations that actually exist. Searching each barrel
    // separately for every missing name is expensive on the Flutter SDK.
    let mut reverse = HashMap::<_, Vec<_>>::new();
    let mut pending = Vec::new();
    for (uri, unit) in &units {
        for (export, spec) in &unit.exports {
            reverse.entry(export).or_default().push((uri, spec));
        }
        for (name, symbol) in &unit.symbols {
            pending.push((uri, name, symbol));
        }
    }
    let mut exported = HashMap::<_, BTreeMap<_, Option<&External>>>::new();
    while let Some((uri, name, symbol)) = pending.pop() {
        let table = exported.entry(uri).or_default();
        if let Some(known) = table.get_mut(name) {
            if known.is_none() || *known == Some(symbol) {
                continue;
            }
            *known = None;
        } else {
            table.insert(name, Some(symbol));
        }
        for &(parent, spec) in reverse.get(uri).into_iter().flatten() {
            if !units[parent].symbols.contains_key(name) && visible(spec, name) {
                pending.push((parent, name, symbol));
            }
        }
    }
    uris.iter()
        .filter_map(|original| {
            let start = resolve_uri("", original)?;
            let table = exported.get(&start)?;
            let symbols = table
                .iter()
                .filter_map(|(&k, v)| Some((k.clone(), (*v)?.clone())))
                .collect::<Symbols>();
            (!symbols.is_empty()).then(|| (original.clone(), symbols))
        })
        .collect()
}

pub fn has_cache(m: &Module) -> bool {
    m.language
        .dart_scope
        .as_ref()
        .is_some_and(|s| s.external_key.is_some())
}

pub fn dependencies(
    root: &Path,
    g: &mut Graph,
    stamps: &BTreeMap<PathBuf, u64>,
    mut replaced: Vec<Module>,
) -> BTreeSet<PathBuf> {
    let mut derived = BTreeSet::new();
    let mut cache = HashMap::new();
    for m in g.files.iter_mut().chain(&mut replaced) {
        if let Some(scope) = m.language.dart_scope.as_mut() {
            let api = std::mem::take(&mut scope.external);
            if let Some(key) = scope.external_key.take() {
                cache.insert(key, api);
                derived.insert(m.path.clone());
            }
        }
    }
    let mut groups = BTreeMap::<_, Vec<usize>>::new();
    for (i, m) in g.files.iter().enumerate() {
        if m.language.dart_scope.is_some()
            && let Some(path) = manifest(g, &m.path)
        {
            groups.entry(path).or_default().push(i);
        }
    }
    for (file, files) in groups {
        let mut wanted = BTreeSet::new();
        let mut steps = Steps::new();
        let mut uris = BTreeSet::new();

        let extensions = files.iter().any(|&i| {
            g.files[i].facts.as_ref().is_some_and(|facts| {
                facts
                    .extensions
                    .values()
                    .any(|name| !facts.fields.contains_key(name))
            })
        });
        for &i in &files {
            let m = &g.files[i];
            requested(m, &mut wanted, &mut steps, extensions);

            uris.extend(
                m.language
                    .dart_imports
                    .iter()
                    .map(|i| i.uri.clone())
                    .filter(|u| u.starts_with("package:") || u == "dart:ui"),
            );
        }
        if wanted.is_empty() || wanted.len() > 1024 || uris.len() > 2048 {
            continue;
        }
        let owner = *files.iter().min_by_key(|&&i| &g.files[i].path).unwrap();
        let m = &mut g.files[owner];
        let Some(scope) = m.language.dart_scope.as_mut() else {
            continue;
        };
        // Snapshot stamps include pubspec, package mapping and library metadata.
        // Keep the summary inside the checksummed index, including negative results.
        let mut h = DefaultHasher::new();
        (&file, stamps.get(&file), &wanted, &uris, &steps).hash(&mut h);
        let key = h.finish();
        if let Some(api) = cache.remove(&key) {
            scope.external = api;
        } else if let Some(packages) = Packages::load(root, &file, &mut Default::default()) {
            scope.external = lookup(&packages, &uris, &wanted, &steps);
        } else {
            continue;
        }
        scope.external_key = Some(key);
        derived.insert(m.path.clone());
    }
    derived
}

impl<'a> flow::DartRules<'a> {
    pub(super) fn external(&self, file: usize, label: &str) -> Option<&'a External> {
        let (alias, name) = label.split_once('.').unwrap_or(("", label));
        if !self.apis.names.contains(name) {
            return None;
        }
        let symbols = self.apis.by_file[file]?;
        let lib = library_id(self.graph, file, self.paths);
        let key = (lib, label.to_owned());
        if let Some(hit) = self.apis.resolved.borrow().get(&key) {
            return *hit;
        }
        let result = self.find_external(symbols, lib, alias, name);
        let mut resolved = self.apis.resolved.borrow_mut();
        if resolved.len() < 16384 {
            resolved.insert(key, result);
        }
        result
    }

    fn find_external(
        &self,
        symbols: &'a Api,
        lib: usize,
        alias: &str,
        name: &str,
    ) -> Option<&'a External> {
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
        argument: &mut dyn FnMut(usize) -> Option<Ty>,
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
            Parameter::Generic { index, inputs } => {
                use codegraph_model::dart::Input;
                if !types.is_empty() {
                    return types
                        .get(*index)?
                        .instantiate(file, &Default::default(), &mut 64);
                }
                let mut inferred = None;
                for arg in inputs {
                    let t = match *arg {
                        Input::Value(i) => argument(i)?,
                        Input::Factory(i) => {
                            let factory = argument(i)?;
                            if factory.0 != "Function" {
                                return None;
                            }
                            factory.1.into_iter().next()?
                        }
                    };
                    if inferred.as_ref().is_some_and(|v| v != &t) {
                        return None;
                    }
                    inferred = Some(t);
                }
                inferred
            }
            Parameter::Declared { library, name } => {
                let prefix = label.split_once('.').map(|(prefix, _)| prefix);
                let qualified = prefix.map_or_else(|| name.clone(), |a| format!("{a}.{name}"));
                if let Some(External::Class { library: decl, .. }) = self.external(file, &qualified)
                    && decl == library
                    && libraries::declaration(self.graph, self.paths, file, &qualified).is_none()
                {
                    return Some(Ty::named(&qualified).with_origin(file));
                }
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

impl Summaries<'_> {
    pub(super) fn shared(
        &self,
        file: usize,
        left: &str,
        right: &str,
        owner: &str,
        result: &str,
    ) -> bool {
        let Some(api) = self.by_file[file] else {
            return false;
        };
        let class = owner.rsplit('.').next().unwrap_or(owner);
        api.values().any(|s| {
            matches!(s.get(class),Some(External::Class{library,..}) if library==left)
                && matches!(s.get(result),Some(External::Class{library,..}) if library==right)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selective_parsing_keeps_exports_and_requested_declarations() {
        let wanted = BTreeSet::from(["Page".to_owned()]);
        let prefix = "export 'page.dart';\n";
        let source = format!("{prefix}class Unrelated {{}}\n");
        assert_eq!(relevant(&source, &wanted), prefix.len());
        for text in [
            "export 'page.dart'\n  show Page;\nclass Unrelated {}",
            "export 'base.dart';\nabstract class Page<T> {}",
        ] {
            assert_eq!(relevant(text, &wanted), text.len());
        }
        assert_eq!(relevant("class Unrelated {}", &wanted), 0);
    }
}
