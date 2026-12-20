//! Reuse only a published generation synchronized by this same LSP connection.
//! A file stamp alone never proves that another file did not add a caller.
use super::*;

pub(crate) struct Delta {
    key: u64,
    scope: u64,
    edits: HashMap<PathBuf, Option<Leaf>>,
}

use codegraph::syntax::incremental::{Leaf, leaf};
type Sites<'a> = HashMap<&'a Point, Vec<(&'a Point, bool)>>;

impl Delta {
    pub(super) fn published(key: u64, scope: u64) -> Self {
        Self {
            key,
            scope,
            edits: HashMap::new(),
        }
    }
    pub(crate) fn record(&mut self, path: &Path, before: &str, after: &str) -> Option<()> {
        if self.edits.len() >= 16 || self.edits.contains_key(path) {
            return None;
        }
        let old = before.trim_end_matches('\n');
        let new = after.trim_end_matches('\n');
        let edit = if old == new && before.ends_with('\n') && after.ends_with('\n') {
            None
        } else {
            // Compare at a complete line boundary, ignoring only extra final empty lines.
            let end = |s: &str| (s.trim_end_matches('\n').len() + 1).min(s.len());
            Some(leaf(path, &before[..end(before)], &after[..end(after)])?)
        };
        self.edits.insert(path.to_owned(), edit);
        Some(())
    }

    pub(super) fn reusable<'a>(
        &self,
        base: &Path,
        index: &Index,
        lang: &str,
        old: &'a Layer,
        project: &mut Project,
    ) -> Option<Sites<'a>> {
        if self.key != old.key
            || self.scope != index.semantic_scope(lang)
            || self.edits.is_empty()
            || !index.skipped().is_empty()
        {
            return None;
        }
        let graph = index.graph().ok()?;
        let mut changed = HashSet::new();
        for (path, edit) in &self.edits {
            let relative = path.strip_prefix(base).ok()?;
            let module = graph
                .files
                .iter()
                .find(|m| m.path == relative && !m.incomplete)?;
            let Some(edit) = edit else { continue };
            // Ask the same server about new identifiers. Even a bare name
            // can resolve through an import or alias in another module.
            if edit.added {
                let uri = uri_of(path).ok()?;
                for &(line, character) in &edit.uses {
                    let params = location(&uri, &json!({"line":line,"character":character}));
                    let reply = project
                        .server
                        .call("textDocument/definition", params)
                        .ok()?;
                    let target = match reply.as_array().map(Vec::as_slice) {
                        Some([one]) => one,
                        Some(_) => return None,
                        None => &reply,
                    };
                    let (to, pos) = definition_site(target);
                    if to.as_str() != Some(uri.as_str()) {
                        return None;
                    }
                    // A same-document import binding is not a local definition.
                    let row = u32::try_from(pos["line"].as_u64()?).ok()? as usize;
                    let col = usize::try_from(pos["character"].as_u64()?).ok()?;
                    let text = project.source_line(&uri, row).ok()?;
                    if !module
                        .functions
                        .iter()
                        .any(|f| f.line == row + 1 && utf16(text, f.col).ok() == Some(col))
                    {
                        return None;
                    }
                }
            }
            let mut occurrences = 0;
            let mut budget = codegraph::source::budget();
            index
                .visit(base, &edit.name, &mut |file| {
                    if language(file) == Some(lang) {
                        let text = codegraph::source::read(base, file)?;
                        budget = budget
                            .checked_sub(text.len() as u64)
                            .context("delta input limit")?;
                        occurrences += text.matches(&edit.name).count();
                        ensure!(occurrences <= usize::from(edit.added), "shared binding");
                    }
                    Ok(())
                })
                .ok()?;
            if occurrences != usize::from(edit.added) {
                return None;
            }
            changed.insert(relative);
        }
        let refs = old.references.as_ref()?;
        let mut keep: HashMap<_, Vec<_>> = old
            .definitions
            .iter()
            .filter(|p| !changed.contains(p.0.as_path()))
            .map(|p| (p, Vec::new()))
            .collect();
        for (site, target, test) in refs {
            if changed.contains(site.0.as_path()) {
                keep.remove(target);
            } else if let Some(items) = keep.get_mut(target) {
                items.push((site, *test));
            }
        }
        Some(keep)
    }
}

#[test]
fn incremental_edits_require_stable_coordinates_and_simple_bindings() {
    let cases = [
        (
            "a.py",
            "def work(): pass\n",
            "def another(): return work()\n",
            "@decorator\ndef another(): pass\n",
        ),
        (
            "a.ts",
            "function work() {}\n",
            "function another() { return work(); }\n",
            "export function another() {}\n",
        ),
        (
            "a.rs",
            "fn work() {}\n",
            "fn another() { work(); }\n",
            "fn another() { generated!(); }\n",
        ),
    ];
    for (file, old, simple, complex) in cases {
        let file = Path::new(file);
        let new = format!("{old}{simple}");
        assert!(
            leaf(file, old, &new).is_some_and(|x| x.added && x.uses.len() == 1),
            "{file:?}"
        );
        assert!(leaf(file, &new, old).is_some_and(|x| !x.added));
        assert!(leaf(file, old, &format!("{old}{complex}")).is_none());
        assert!(leaf(file, old, &format!("{simple}{old}")).is_none());
    }
}
