#[cfg(test)]
mod tests {
    use super::super::*;
    use codegraph_swift_lsp::changes::edit;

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
            layout: swift::capture(&old),
            definitions: vec![target.clone()],
            references: Some(vec![(site, target, false)]),
            ..Default::default()
        };
        let mut buffers = Buffers::capture(&root, [&a, &b]);
        for (path, _before, after) in [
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
            assert!(buffers.prepare(&path, after).is_some());
            fs::write(path, after).unwrap();
        }
        Index::refresh(&root).unwrap();
        let new = Index::current(&root).unwrap();
        let layout = swift::capture(&new).unwrap();
        let keep = buffers
            .reusable(&root, new.graph().unwrap(), &layer, &layout)
            .unwrap();
        let sites = &keep[&Point("A.swift".into(), 4, 6)];
        assert_eq!(sites.len(), 1);
        assert_eq!(sites[0].0.0, Path::new("B.swift"));
        assert_eq!((sites[0].0.1, sites[0].0.2, sites[0].1), (2, 15, false));
    }
}
