//! Common import traversal and lexical scope lookup. Policies supply file and ambiguity rules.
use super::*;
pub trait Bindings {
    const FOLLOW_IMPORTS: bool = false;
    const INLINE: bool = false;
    fn accepts(path: &Path) -> bool;
    fn source(graph: &Graph, file: usize, source: &str, paths: &Paths) -> Option<usize>;
    fn select(_: &Graph, _: impl Iterator<Item = Id>) -> Option<Id> {
        None
    }
    fn fallback(_: &Graph, _: usize, _: &str, _: &Paths) -> Option<Id> {
        None
    }
}
impl Graph {
    pub fn imported_by<'a, B: Bindings>(
        &'a self,
        mut file: usize,
        mut source: &'a str,
        mut name: &'a str,
        paths: &HashMap<PathBuf, usize>,
    ) -> Option<Id> {
        let mut seen = std::collections::HashSet::new();
        loop {
            file = B::source(self, file, source, paths)?;
            if B::INLINE && self.modules.scope(file).is_some() {
                return match self.modules.value(file, name)? {
                    modules::Symbol::Function(id) => Some(id),
                    _ => None,
                };
            }
            let m = self.files.get(file)?;
            if m.incomplete || !B::accepts(&m.path) || !seen.insert((file, name)) {
                return None;
            }
            if B::FOLLOW_IMPORTS
                && let Some((src, original)) = m.imports.get(name)
            {
                if original == "*"
                    || src.is_empty()
                    || m.functions
                        .iter()
                        .any(|f| f.parent.is_none() && f.owner.is_empty() && f.name == name)
                {
                    return None;
                }
                source = src;
                name = original;
                continue;
            }
            if let Some((src, original)) = m.exports.get(name) {
                if !src.is_empty() {
                    if m.functions
                        .iter()
                        .any(|f| f.name == name && f.owner.is_empty())
                    {
                        return None;
                    }
                    source = src;
                    name = original;
                    continue;
                }
                name = original;
                if let Some((src, original)) = m.imports.get(name) {
                    source = src;
                    name = original;
                    continue;
                }
            }
            return single(
                m.functions
                    .iter()
                    .enumerate()
                    .filter(|(_, f)| f.name == name && f.owner.is_empty())
                    .map(|(i, _)| (file, i)),
            );
        }
    }

    pub fn local_binding<B: Bindings>(
        &self,
        from: Id,
        call: &Call,
        names: &Names,
        paths: &Paths,
    ) -> Option<Id> {
        let module = &self.files[from.0];
        let local = |id| self.function(id);
        let import = module.imports.get(&call.name);
        let options = names.get(&call.name).map_or(&[][..], Vec::as_slice);
        let mut scope = Some(from.1);
        loop {
            let mut hits = options.iter().copied().filter(|&id| {
                id.0 == from.0
                    && local(id).parent == scope
                    && (!B::INLINE
                        || module.inline.iter().all(|s| {
                            !s.contains((local(id).line, local(id).col))
                                || s.contains((call.line, call.col))
                        }))
                    && (scope.is_some() || local(id).owner.is_empty())
            });
            if let Some(hit) = hits.next() {
                if scope.is_none() && import.is_some() {
                    return None;
                }
                let Some(second) = hits.next() else {
                    return Some(hit);
                };
                if !B::INLINE {
                    return None;
                }
                return B::select(self, [hit, second].into_iter().chain(hits));
            }
            let Some(current) = scope else {
                if let Some((source, original)) = import {
                    return self.imported_by::<B>(from.0, source, original, paths);
                }
                return if B::INLINE {
                    B::fallback(self, from.0, &call.name, paths)
                } else {
                    None
                };
            };
            scope = local((from.0, current)).parent;
        }
    }
}
