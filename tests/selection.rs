//! Exercise this target with individual product features as well as the default set.
use std::{collections::BTreeSet, fs, path::PathBuf};

#[test]
fn discovery_and_index_agree_with_the_compiled_languages() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let mut expected = BTreeSet::new();
    for (file, lang, enabled) in [
        ("lib.rs", "rust", cfg!(feature = "rust")),
        ("test.py", "python", cfg!(feature = "python")),
        ("main.swift", "swift", cfg!(feature = "swift")),
        ("app.tsx", "typescript", cfg!(feature = "typescript")),
        ("view.js", "typescript", cfg!(feature = "typescript")),
        ("index.html", "html", cfg!(feature = "html")),
        ("style.css", "css", cfg!(feature = "css")),
        ("app.dart", "dart", cfg!(feature = "dart")),
    ] {
        let path = root.join(file);
        fs::write(&path, "\n").unwrap();
        assert_eq!(
            codegraph::language(&path),
            enabled.then_some(lang),
            "{file}"
        );
        if enabled {
            expected.insert(PathBuf::from(file));
        }
    }
    let index = codegraph::Index::isolated(&root).unwrap();
    let actual = index
        .graph()
        .unwrap()
        .files
        .iter()
        .map(|m| m.path.clone())
        .collect::<BTreeSet<_>>();
    assert_eq!(actual, expected);
}

#[test]
fn published_snapshot_identifies_the_active_grammars() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    use std::os::unix::fs::DirBuilderExt;
    fs::DirBuilder::new()
        .mode(0o700)
        .create(root.join(".codegraph"))
        .unwrap();
    for name in [
        "test.rs",
        "test.py",
        "test.swift",
        "test.ts",
        "test.css",
        "test.html",
        "test.dart",
    ] {
        fs::write(root.join(name), "\n").unwrap();
    }
    codegraph::Index::refresh_with_output(&root, false).unwrap();
    codegraph::Index::current(&root).unwrap();
    let data = fs::read(root.join(".codegraph/cache/sources")).unwrap();
    let header: serde_json::Value =
        serde_json::from_slice(data[8..].split(|&c| c == b'\n').next().unwrap()).unwrap();
    let versions: Vec<(String, String)> =
        serde_json::from_value(header["analyzers"].clone()).unwrap();
    assert!(versions.is_sorted());
    let names = versions
        .iter()
        .map(|(name, version)| {
            assert!(!version.is_empty());
            name.as_str()
        })
        .collect::<BTreeSet<_>>();
    assert_eq!(names.len(), versions.len());
    for name in ["core", "analysis", "parser"] {
        assert!(names.contains(name));
    }
    for (name, enabled) in [
        ("rust", cfg!(feature = "rust")),
        ("python", cfg!(feature = "python")),
        ("swift", cfg!(feature = "swift")),
        ("typescript", cfg!(feature = "typescript")),
        ("css", cfg!(feature = "css")),
        ("html", cfg!(feature = "html")),
        ("dart", cfg!(feature = "dart")),
    ] {
        assert_eq!(names.contains(name), enabled, "{name}");
        for suffix in ["", "-syntax", "-semantics", "-project"] {
            let package = format!("{name}{suffix}");
            if std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("crates")
                .join(&package)
                .join("Cargo.toml")
                .is_file()
            {
                assert_eq!(
                    names.contains(format!("codegraph-{package}").as_str()),
                    enabled,
                    "{package} missing or unselected"
                );
            }
        }
        assert!(!names.contains(format!("codegraph-{name}-lsp").as_str()));
    }
}
