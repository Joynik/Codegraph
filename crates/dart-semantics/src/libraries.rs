//! Rebuild the public library names after paths and reciprocal part directives
//! are known. Propagate a declaration once per library, including through cycles.
use super::*;
use std::collections::{HashSet, VecDeque};

pub(super) fn prepare(g: &mut Graph, paths: &Paths) {
    let mut reverse = HashMap::<usize, Vec<(usize, &str)>>::new();
    let mut local = HashMap::<usize, HashMap<&str, Vec<usize>>>::new();
    for (file, m) in g.files.iter().enumerate() {
        if language(&m.path) != Some("dart") {
            continue;
        }
        let lib = library_id(g, file, paths);
        let names = local.entry(lib).or_default();
        for r in &m.relations {
            if matches!(r.kind.as_str(), "class" | "type_alias") {
                names.entry(&r.symbol).or_default().push(file);
            }
        }
        for f in &m.functions {
            if f.owner.is_empty() && f.parent.is_none() {
                names.entry(&f.name).or_default().push(file);
            }
        }
        if file != lib {
            continue;
        }
        for v in &m.language.dart_imports {
            if v.spec.starts_with("library_export ")
                && let Some(&target) = v.path.as_ref().and_then(|p| paths.get(p))
            {
                reverse.entry(target).or_default().push((lib, &v.spec));
            }
        }
    }
    let mut queue = VecDeque::new();
    let mut seen = HashSet::new();
    for (&lib, names) in &local {
        for (&name, files) in names {
            for &file in files {
                if seen.insert((lib, name, file)) {
                    queue.push_back((lib, name, file));
                }
            }
        }
    }
    let mut symbols = HashMap::<usize, HashMap<String, Vec<usize>>>::new();
    while let Some((lib, name, file)) = queue.pop_front() {
        symbols
            .entry(lib)
            .or_default()
            .entry(name.to_owned())
            .or_default()
            .push(file);
        for &(dst, spec) in reverse.get(&lib).into_iter().flatten() {
            if !local[&dst].contains_key(name)
                && visible(spec, name)
                && seen.insert((dst, name, file))
            {
                queue.push_back((dst, name, file));
            }
        }
    }
    for (file, m) in g.files.iter_mut().enumerate() {
        if let Some(scope) = m.language.dart_scope.as_mut() {
            scope.symbols = symbols.remove(&file).unwrap_or_default();
        }
    }
}

pub(super) fn symbols<'a>(g: &'a Graph, file: usize, name: &str) -> &'a [usize] {
    g.files[file]
        .language
        .dart_scope
        .as_ref()
        .and_then(|s| s.symbols.get(name))
        .map_or(&[], Vec::as_slice)
}

/// Export directives publish names to clients but never import them locally.
pub(super) fn sources(
    g: &Graph,
    paths: &Paths,
    file: usize,
    prefix: &str,
    name: &str,
) -> Vec<usize> {
    let lib = library_id(g, file, paths);
    if prefix.is_empty() {
        let local: Vec<_> = symbols(g, lib, name)
            .iter()
            .copied()
            .filter(|&i| library_id(g, i, paths) == lib)
            .collect();
        if !local.is_empty() {
            return local;
        }
    }
    let mut result = Vec::new();
    for v in &g.files[lib].language.dart_imports {
        if v.spec.starts_with("import_specification ")
            && v.alias == prefix
            && visible(&v.spec, name)
            && let Some(&i) = v.path.as_ref().and_then(|p| paths.get(p))
        {
            result.extend_from_slice(symbols(g, i, name));
        }
    }
    result.sort_unstable();
    result.dedup();
    result
}

pub(super) fn declaration(
    g: &Graph,
    paths: &Paths,
    file: usize,
    label: &str,
) -> Option<(usize, String)> {
    let (alias, name) = label.split_once('.').unwrap_or(("", label));
    let i = single(
        sources(g, paths, file, alias, name)
            .into_iter()
            .filter(|&i| {
                g.files[i]
                    .facts
                    .as_ref()
                    .is_some_and(|f| f.fields.contains_key(name))
            }),
    )?;
    Some((i, name.to_owned()))
}

/// Search the concrete class, its mixins (last applied first), then its base.
/// A mixin's "on" clause constrains super inside that mixin, not the host order.
pub(super) fn member(
    g: &Graph,
    paths: &Paths,
    start: (usize, String),
    skip_self: bool,
    ids: &[Id],
) -> Option<Id> {
    let mut current = Some(start);
    let mut contracts = Vec::new();
    let find = |file: usize, owner: &str| {
        single(ids.iter().copied().filter(|&id| {
            let f = g.function(id);
            id.0 == file && f.parent.is_none() && f.owner == owner
        }))
    };
    for depth in 0..32 {
        let Some((file, owner)) = current.take() else {
            break;
        };
        if (depth != 0 || !skip_self)
            && let Some(id) = find(file, &owner)
        {
            return Some(id);
        }
        let m = &g.files[file];
        let scope = m.language.dart_scope.as_ref()?;
        for mixin in scope.mixins.get(&owner).into_iter().flatten().rev() {
            if let Some((i, mix)) = declaration(g, paths, file, &mixin.name)
                && let Some(id) = find(i, &mix)
            {
                return Some(id);
            }
        }
        if !skip_self {
            contracts.extend(
                scope
                    .interfaces
                    .get(&owner)
                    .into_iter()
                    .flatten()
                    .map(|s| (file, s)),
            );
        }
        current = m
            .bases
            .get(&owner)
            .and_then(|b| declaration(g, paths, file, b));
    }
    let mut result = None;
    for (file, interface) in contracts {
        if let Some((i, name)) = declaration(g, paths, file, interface)
            && let Some(id) = find(i, &name)
        {
            if result.is_some_and(|old| old != id) {
                return None;
            }
            result = Some(id);
        }
    }
    result
}
