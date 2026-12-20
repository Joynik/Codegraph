//! Reuse only exact file revisions synchronized by the current Swift server.
use crate::changes::{Edit, edit};
use codegraph_core::graph::Graph;
use codegraph_project::{language, source};
use codegraph_semantic_layer::{Layer, Layout, Point};
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
};
type Sites = HashMap<Point, Vec<(Point, bool)>>;
#[derive(Default)]
pub struct Buffers {
    sources: HashMap<PathBuf, String>,
    edits: HashMap<PathBuf, Edit>,
}

impl Buffers {
    pub fn capture<'a>(root: &Path, paths: impl IntoIterator<Item = &'a PathBuf>) -> Self {
        let mut result = Self::default();
        let mut remaining = 8 * 1024 * 1024usize;
        for path in paths.into_iter().filter(|p| language(p) == Some("swift")) {
            if let Ok(text) = source::read(root, path) {
                let Some(left) = remaining.checked_sub(text.capacity()) else {
                    break;
                };
                remaining = left;
                result.sources.insert(path.clone(), text);
            }
        }
        result
    }

    pub fn prepare(&mut self, path: &Path, new: &str) -> Option<String> {
        if self.edits.len() >= 8 {
            return None;
        }
        let old = self.sources.remove(path)?;
        self.edits.insert(path.to_owned(), edit(path, &old, new)?);
        Some(old)
    }

    pub fn reusable(&self, base: &Path, g: &Graph, old: &Layer, current: &Layout) -> Option<Sites> {
        let prior = old.layout.as_ref()?;
        if self.edits.is_empty()
            || prior.scope != current.scope
            || prior.files.len() != current.files.len()
        {
            return None;
        }
        let mut changed = HashMap::new();
        let mut names = HashSet::new();
        for (path, file) in &current.files {
            let previous = prior.files.get(path)?;
            if previous.raw == file.raw {
                continue;
            }
            let e = self.edits.get(&base.join(path))?;
            if (e.before, e.after) != (previous.raw, file.raw) {
                return None;
            }
            names.extend(e.names.iter().map(String::as_str));
            changed.insert(path, e);
        }
        if changed.len() != self.edits.len() {
            return None;
        }
        // A constructor call can use a type name or an alias instead of init.
        names.insert("init");
        let translate = |point: &Point| -> Option<Point> {
            let mut result = point.clone();
            if let Some(edit) = changed.get(&point.0) {
                result.1 = edit.shift(point.1)?;
            }
            Some(result)
        };
        // Translate both endpoints independently. An old row may now
        // belong to a different declaration after an insertion or deletion.
        let old_defs = old
            .definitions
            .iter()
            .map(translate)
            .collect::<Option<HashSet<_>>>()?;
        let mut keep = HashMap::new();
        for (id, f) in g.definitions() {
            if f.name
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'_')
                && !names.contains(f.name.as_str())
                && let Some(p) = old_defs.get(&Point::of(g, id))
            {
                keep.insert(p.clone(), Vec::new());
            }
        }
        for (site, target, test) in old.references.as_ref()? {
            let target = translate(target)?;
            // Test membership in the original body before translating.
            if changed
                .get(&site.0)
                .is_some_and(|e| e.rows.contains(&site.1))
            {
                keep.remove(&target);
            } else if let Some(sites) = keep.get_mut(&target) {
                sites.push((translate(site)?, *test));
            }
        }
        Some(keep)
    }
}

// Build the complete translation before touching the saved layer. A
// reference outside the known definitions and calls requires SourceKit.
pub fn rebase(current: Layout, previous: &Layer, key: u64) -> Option<Layer> {
    let old = previous.layout.as_ref()?;
    if old.scope != current.scope || current.files.len() != old.files.len() {
        return None;
    }
    let mut moves = HashMap::new();
    for (path, new) in &current.files {
        let prior = old.files.get(path)?;
        if prior.raw == new.raw {
            continue;
        }
        if prior.syntax.is_none()
            || new.syntax != prior.syntax
            || prior.positions.len() != new.positions.len()
        {
            return None;
        }
        let mut positions = HashMap::new();
        for (&a, &b) in prior.positions.iter().zip(&new.positions) {
            if positions.insert(a, b).is_some_and(|p| p != b) {
                return None;
            }
        }
        moves.insert(path.as_path(), positions);
    }
    let point = |p: &Point| -> Option<Point> {
        let Some(map) = moves.get(p.0.as_path()) else {
            return Some(p.clone());
        };
        let &(line, col) = map.get(&(p.1, p.2))?;
        Some(Point(p.0.clone(), line, col))
    };
    let definitions = previous
        .definitions
        .iter()
        .map(point)
        .collect::<Option<_>>()?;
    let calls = previous
        .calls
        .iter()
        .map(|(a, b)| Some((point(a)?, point(b)?)))
        .collect::<Option<_>>()?;
    let references = match &previous.references {
        None => None,
        Some(refs) => Some(
            refs.iter()
                .map(|(a, b, test)| Some((point(a)?, point(b)?, *test)))
                .collect::<Option<_>>()?,
        ),
    };
    Some(Layer {
        partial: None,
        occurrences: None,
        key,
        settings: previous.settings,
        offline: None,
        definitions,
        calls,
        references,
        layout: Some(current),
    })
}
