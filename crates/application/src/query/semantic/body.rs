//! Reuse only exact file revisions synchronized by the current Swift server.
use super::*;
use codegraph_swift_lsp::changes::{Edit, edit};
type Sites = HashMap<Point, Vec<(Point, bool)>>;
#[derive(Default)]
pub(crate) struct Buffers {
    sources: HashMap<PathBuf, String>,
    edits: HashMap<PathBuf, Edit>,
}

impl Buffers {
    pub(super) fn capture(root: &Path, stamp: &workspace::Stamp) -> Self {
        let mut result = Self::default();
        let mut remaining = 8 * 1024 * 1024usize;
        for path in stamp.files.keys().filter(|p| language(p) == Some("swift")) {
            if let Ok(text) = codegraph::source::read(root, path) {
                let Some(left) = remaining.checked_sub(text.capacity()) else {
                    break;
                };
                remaining = left;
                result.sources.insert(path.clone(), text);
            }
        }
        result
    }

    pub(crate) fn prepare(&mut self, path: &Path, new: &str) -> Option<String> {
        if self.edits.len() >= 8 {
            return None;
        }
        let old = self.sources.remove(path)?;
        self.edits.insert(path.to_owned(), edit(path, &old, new)?);
        Some(old)
    }

    pub(super) fn reusable(
        &self,
        base: &Path,
        g: &Graph,
        old: &Layer,
        current: &swift::Layout,
    ) -> Option<Sites> {
        let prior = old.swift.as_ref()?;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn swift_body_tracks_function_values_and_whole_method() {
        let path = Path::new("Demo.swift");
        let old = "func f() -> Bool {\n    return direct()\n}\n";
        let new = "func f() -> Bool {\n    let check = indirect; return check()\n}\n";
        for (before, after) in [(old, new), (new, old)] {
            let change = edit(path, before, after).unwrap();
            assert!(change.names.contains("indirect"));
            assert!(change.names.contains("direct"));
            assert!(change.rows.contains(&2));
        }
    }

    #[test]
    fn swift_body_shifts_following_rows_in_both_directions() {
        let path = Path::new("Demo.swift");
        let old = "func f() { a() }\nfunc g() { b() }\n";
        let new = "func f() {\n a() }\nfunc g() { b() }\n";
        for (before, after, from, to) in [(old, new, 2, 3), (new, old, 3, 2)] {
            let change = edit(path, before, after).unwrap();
            assert_eq!(change.shift(1), Some(1));
            assert_eq!(change.shift(from), Some(to));
            assert_eq!(change.shift(from + 10), Some(to + 10));
        }
    }

    #[test]
    fn swift_tracks_each_changed_function() {
        let old = "func f() { a() }\nfunc g() { b() }\n";
        let new = "func f() { c() }\nfunc g() { d() }\n";
        let change = edit(Path::new("Demo.swift"), old, new).unwrap();
        assert!(change.rows.contains(&1));
        assert!(change.rows.contains(&2));
        assert!(!change.rows.contains(&3));
        for name in ["a", "b", "c", "d"] {
            assert!(change.names.contains(name));
        }
    }

    #[test]
    fn swift_shifts_between_bodies_even_when_total_lines_match() {
        let path = Path::new("Demo.swift");
        let old = "func f() { a() }\nfunc mid() {}\nfunc g() {\n b() }\nfunc last() {}\n";
        let new = "func f() {\n c() }\nfunc mid() {}\nfunc g() { d() }\nfunc last() {}\n";
        for (a, b, from, to) in [(old, new, 2, 3), (new, old, 3, 2)] {
            let change = edit(path, a, b).unwrap();
            assert!(!change.rows.contains(&from));
            assert_eq!(change.shift(from), Some(to));
            assert_eq!(change.shift(5), Some(5));
        }
        for invalid in [
            new.replace("mid()", "renamed()"),
            new.replace("d()", "#macro()"),
            format!("{new}func added() {{}}\n"),
        ] {
            assert!(edit(path, old, &invalid).is_none());
        }
    }

    #[test]
    fn swift_body_rejects_unstable_scope_and_positions() {
        let path = Path::new("Demo.swift");
        let old = "func f() { a() }\nfunc g() { b() }\n";
        for new in [
            "func h() { a() }\nfunc g() { b() }\n",
            "func f() { #macro() }\nfunc g() { b() }\n",
            "func f() { func nested() {} }\nfunc g() { b() }\n",
            "func f() { c( }\nfunc g() { b() }\n",
        ] {
            assert!(edit(path, old, new).is_none(), "{new}");
        }
    }

    #[test]
    fn swift_reuse_moves_both_ends_of_a_cross_file_reference() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let a = root.join("A.swift");
        let b = root.join("B.swift");
        let compact = "func first() { print(1) }\nfunc target() {}\n";
        let expanded = "func second() {\n    print(2)\n}\nfunc call() { target() }\n";
        fs::write(&a, compact).unwrap();
        fs::write(&b, expanded).unwrap();
        Index::refresh(&root).unwrap();
        let old = Index::current(&root).unwrap();
        let target = Point("A.swift".into(), 2, 6);
        let site = Point("B.swift".into(), 4, 15);
        let layer = Layer {
            swift: swift::Layout::capture(&old),
            definitions: vec![target.clone()],
            references: Some(vec![(site, target, false)]),
            ..Default::default()
        };
        let mut buffers = Buffers::default();
        for (path, before, after) in [
            (
                a,
                compact,
                "func first() {\n    print(3)\n}\nfunc target() {}\n",
            ),
            (
                b,
                expanded,
                "func second() { print(4) }\nfunc call() { target() }\n",
            ),
        ] {
            buffers.sources.insert(path.clone(), before.into());
            assert!(buffers.prepare(&path, after).is_some());
            fs::write(path, after).unwrap();
        }
        Index::refresh(&root).unwrap();
        let new = Index::current(&root).unwrap();
        let layout = swift::Layout::capture(&new).unwrap();
        let keep = buffers
            .reusable(&root, new.graph().unwrap(), &layer, &layout)
            .unwrap();
        let sites = &keep[&Point("A.swift".into(), 4, 6)];
        assert_eq!(sites.len(), 1);
        assert_eq!(sites[0].0.0, Path::new("B.swift"));
        assert_eq!((sites[0].0.1, sites[0].0.2, sites[0].1), (2, 15, false));
    }
}
