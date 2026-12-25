//! Exercise this target with individual product features as well as the default set.
use std::{collections::BTreeSet, fs, path::PathBuf};

#[test]
fn discovery_and_index_agree_with_the_compiled_languages() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let mut expected = BTreeSet::new();
    for (file, lang, enabled) in [
        (
            "lib.rs",
            "rust",
            cfg!(any(
                feature = "rust",
                feature = "rust-syntax",
                feature = "rust-lsp",
                feature = "rust-native"
            )),
        ),
        (
            "test.py",
            "python",
            cfg!(any(
                feature = "python",
                feature = "python-syntax",
                feature = "python-lsp",
                feature = "python-native"
            )),
        ),
        (
            "main.swift",
            "swift",
            cfg!(any(
                feature = "swift",
                feature = "swift-syntax",
                feature = "swift-lsp"
            )),
        ),
        (
            "app.tsx",
            "typescript",
            cfg!(any(
                feature = "typescript",
                feature = "typescript-syntax",
                feature = "typescript-lsp"
            )),
        ),
        (
            "view.js",
            "typescript",
            cfg!(any(
                feature = "typescript",
                feature = "typescript-syntax",
                feature = "typescript-lsp"
            )),
        ),
        (
            "index.html",
            "html",
            cfg!(any(
                feature = "html",
                feature = "html-syntax",
                feature = "html-lsp"
            )),
        ),
        (
            "style.css",
            "css",
            cfg!(any(
                feature = "css",
                feature = "css-syntax",
                feature = "css-lsp"
            )),
        ),
        (
            "app.dart",
            "dart",
            cfg!(any(
                feature = "dart",
                feature = "dart-syntax",
                feature = "dart-lsp"
            )),
        ),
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
        (
            "rust",
            cfg!(any(
                feature = "rust",
                feature = "rust-syntax",
                feature = "rust-lsp",
                feature = "rust-native"
            )),
        ),
        (
            "python",
            cfg!(any(
                feature = "python",
                feature = "python-syntax",
                feature = "python-lsp",
                feature = "python-native"
            )),
        ),
        (
            "swift",
            cfg!(any(
                feature = "swift",
                feature = "swift-syntax",
                feature = "swift-lsp"
            )),
        ),
        (
            "typescript",
            cfg!(any(
                feature = "typescript",
                feature = "typescript-syntax",
                feature = "typescript-lsp"
            )),
        ),
        (
            "css",
            cfg!(any(
                feature = "css",
                feature = "css-syntax",
                feature = "css-lsp"
            )),
        ),
        (
            "html",
            cfg!(any(
                feature = "html",
                feature = "html-syntax",
                feature = "html-lsp"
            )),
        ),
        (
            "dart",
            cfg!(any(
                feature = "dart",
                feature = "dart-syntax",
                feature = "dart-lsp"
            )),
        ),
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

#[cfg(all(
    any(feature = "rust-syntax", feature = "rust-native"),
    not(any(feature = "rust-lsp", feature = "rust"))
))]
#[test]
fn configured_command_cannot_activate_an_omitted_adapter() {
    let home = tempfile::tempdir().unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    fs::write(root.join("lib.rs"), "fn leaf(){} fn parent(){leaf();}").unwrap();
    fs::write(
        root.join("config.toml"),
        r#"[rust]
mode="dynamic"
[rust-lsp]
enabled=true
command=["/bin/sh","-c","touch attempted"]
"#,
    )
    .unwrap();
    for args in [vec!["index"], vec!["callers", "leaf", "--json"]] {
        let out = std::process::Command::new(env!("CARGO_BIN_EXE_codegraph"))
            .current_dir(&root)
            .env("HOME", home.path())
            .env("XDG_CONFIG_HOME", home.path())
            .args(&args)
            .args(["--config", "config.toml"])
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        assert!(!root.join("attempted").exists());
        if args[0] == "callers" {
            assert!(String::from_utf8(out.stdout).unwrap().contains("parent"));
        }
    }
}
