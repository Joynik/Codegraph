//! Rebase Swift semantic sites only when syntax and token boundaries agree.
//! File order is fixed by the snapshot. No source text or server handles persist.
use super::*;
use std::collections::BTreeMap;

type Position = (usize, usize);
#[derive(Serialize, Deserialize)]
pub(super) struct File {
    pub(super) raw: u128,
    syntax: Option<u128>,
    positions: Vec<Position>,
}

#[derive(Serialize, Deserialize)]
pub(super) struct Layout {
    pub(super) scope: u64,
    pub(super) files: BTreeMap<PathBuf, File>,
}

impl Layout {
    pub(super) fn capture(index: &Index) -> Option<Self> {
        if !index.skipped().is_empty() {
            return None;
        }
        let mut files = BTreeMap::new();
        for module in &index.graph().ok()?.files {
            if language(&module.path) != Some("swift") {
                continue;
            }
            let (raw, syntax) = module.fingerprints?;
            let positions = module
                .functions
                .iter()
                .flat_map(|f| {
                    std::iter::once((f.line, f.col)).chain(f.calls.iter().map(|c| (c.line, c.col)))
                })
                .collect();
            files.insert(
                module.path.clone(),
                File {
                    raw,
                    syntax,
                    positions,
                },
            );
        }
        Some(Self {
            scope: index.semantic_scope("swift"),
            files,
        })
    }

    // Build the complete translation before touching the saved layer. A
    // reference outside the known definitions and calls requires SourceKit.
    pub(super) fn rebase(self, previous: &Layer, key: u64) -> Option<Layer> {
        let old = previous.swift.as_ref()?;
        if old.scope != self.scope || self.files.len() != old.files.len() {
            return None;
        }
        let mut moves = HashMap::new();
        for (path, new) in &self.files {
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
            swift: Some(self),
        })
    }
}
