//! Compatibility across the library boundary and the installed executables.
use codegraph::graph::MatchesTarget;
use std::{fs, process::Command};

#[test]
fn binary_and_facade_agree_on_a_direct_call() {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().canonicalize().unwrap();
    fs::write(
        base.join("lib.rs"),
        "fn target() {}
fn caller() { target(); }
",
    )
    .unwrap();
    let index = codegraph::Index::isolated(&base).unwrap();
    let g = index.graph().unwrap();
    let (id, _) = g.definitions().find(|(_, f)| f.name == "target").unwrap();
    assert_eq!(g.incoming(id).count(), 1);
    for exe in [env!("CARGO_BIN_EXE_codegraph"), env!("CARGO_BIN_EXE_cg")] {
        let out = Command::new(exe)
            .current_dir(&base)
            .env("HOME", &base)
            .args(["callers", "target", "--safe", "--json"])
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        let result: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(result["rows"][0]["symbol"], "caller");
        assert_eq!(result["rows"][0]["site"], "lib.rs:2:15");
    }
}

#[test]
fn native_is_scoped_validated_and_never_run_by_queries() {
    use std::os::unix::fs::PermissionsExt;
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let bin = root.join("worker");
    let src = root.join("lib.rs");
    fs::write(&src, "fn a() {}\nfn b() {}\nfn caller() { a(); }\n").unwrap();
    fs::write(
        &bin,
        r#"#!/bin/sh
test "$1" = --prepared || exit 2
cat > request
echo run >> count
echo '{"version":1,"calls":[[[0,3,15],[0,2,4]]]}'
"#,
    )
    .unwrap();
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o700)).unwrap();
    let run = |args: &[&str]| {
        let out = Command::new(env!("CARGO_BIN_EXE_codegraph"))
            .env("HOME", &root)
            .current_dir(&root)
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        String::from_utf8(out.stdout).unwrap()
    };
    let path = bin.to_str().unwrap();
    run(&["index", "--rust-native", path]);
    let calls = || run(&["callees", "caller", "--json", "--rust-native", path]);
    let native = calls();
    assert!(native.contains("→nativegraph"), "{native}");
    assert!(native.contains("\"symbol\":\"b\""), "{native}");
    assert!(run(&["callees", "caller", "--json"]).contains("\"symbol\":\"a\""));
    assert_eq!(fs::read_to_string(root.join("count")).unwrap(), "run\n");
    fs::write(
        &src,
        "fn a() {}\nfn b() {}\nfn caller() { a(); } // changed\n",
    )
    .unwrap();
    assert!(calls().contains("\"symbol\":\"a\""));
    fs::write(
        &bin,
        "#!/bin/sh\necho '{\"version\":1,\"calls\":[[[0,3,15],[0,2,4]],[[0,3,15],[7,4,1]]]}'\n",
    )
    .unwrap();
    run(&["index", "--rust-native", path]);
    assert!(calls().contains("\"symbol\":\"a\""));
}

#[test]
fn relinking_preserves_language_boundaries_and_reverse_edges() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    fs::write(root.join("lib.rs"), "fn run() { target(); } fn target() {}").unwrap();
    fs::write(
        root.join("run.py"),
        "def target(): pass\ndef run(): target()\n",
    )
    .unwrap();
    fs::write(
        root.join("app.ts"),
        "function run(){target()} function target(){}",
    )
    .unwrap();
    let mut index = codegraph::Index::isolated(&root).unwrap();
    let graph = index.graph_mut().unwrap();
    for _ in 0..2 {
        let mut count = 0;
        for (id, f) in graph.definitions().filter(|(_, f)| f.name == "target") {
            let mut incoming = graph.incoming(id);
            let (from, _) = incoming.next().unwrap();
            assert_eq!(from.0, id.0);
            assert_eq!(graph.function(from).name, "run");
            assert!(incoming.next().is_none());
            assert!(f.matches_target(&graph.files[id.0].path, "target"));
            count += 1;
        }
        assert_eq!(count, 3);
        graph.files.reverse();
        graph.link();
    }
}

#[test]
fn graph_engine_has_no_analyzer_dependencies() {
    for package in ["api", "facts", "model", "core"] {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("crates")
            .join(package)
            .join("Cargo.toml");
        let manifest: toml::Table = toml::from_str(&fs::read_to_string(path).unwrap()).unwrap();
        for (name, dep) in manifest["dependencies"].as_table().unwrap() {
            let name = dep
                .get("package")
                .and_then(toml::Value::as_str)
                .unwrap_or(name);
            assert!(
                matches!(name, "codegraph-api" | "codegraph-model" | "serde")
                    || package == "model" && name == "codegraph-facts",
                "{package} depends on {name}"
            );
        }
    }
}

#[test]
fn lower_layers_do_not_depend_on_hosts() {
    for (package, allowed) in [
        ("syntax", &["codegraph-api"][..]),
        ("query", &["codegraph-core"][..]),
        ("watch", &[][..]),
        ("lsp", &[][..]),
        ("ipc", &[][..]),
        ("server-policy", &[][..]),
        (
            "semantic-layer",
            &["codegraph-core", "codegraph-project"][..],
        ),
        ("native-client", &["codegraph-api"][..]),
        ("output", &["codegraph-cli"][..]),
        ("project", &["codegraph-languages"][..]),
        (
            "dom",
            &[
                "codegraph-core",
                "codegraph-project",
                "codegraph-model",
                "codegraph-parser",
                "codegraph-bridge-dom",
                "codegraph-script-bindings",
            ][..],
        ),
        ("facts", &[][..]),
        (
            "frontend",
            &["codegraph-api", "codegraph-syntax", "codegraph-core"][..],
        ),
        (
            "storage",
            &[
                "codegraph-core",
                "codegraph-parser",
                "codegraph-project",
                "codegraph-ipc",
            ][..],
        ),
    ] {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("crates")
            .join(package)
            .join("Cargo.toml");
        let manifest: toml::Table = toml::from_str(&fs::read_to_string(path).unwrap()).unwrap();
        for (name, dep) in manifest["dependencies"].as_table().unwrap() {
            let name = dep
                .get("package")
                .and_then(toml::Value::as_str)
                .unwrap_or(name);
            assert!(
                !name.starts_with("codegraph-") || allowed.contains(&name),
                "{package} depends on {name}"
            );
            assert!(
                !name.starts_with("tree-sitter-"),
                "{package} links a concrete grammar"
            );
        }
    }
}

#[test]
fn reusable_layers_cannot_reach_hosts_or_semantic_engines() {
    use std::collections::{BTreeMap, BTreeSet};
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("crates");
    let mut graph = BTreeMap::new();
    for entry in fs::read_dir(root).unwrap() {
        let file = entry.unwrap().path().join("Cargo.toml");
        if !file.is_file() {
            continue;
        }
        let manifest: toml::Table = toml::from_str(&fs::read_to_string(file).unwrap()).unwrap();
        let mut edges = Vec::new();
        for section in ["dependencies", "build-dependencies"] {
            if let Some(table) = manifest.get(section).and_then(toml::Value::as_table) {
                for (key, dep) in table {
                    let name = dep
                        .get("package")
                        .and_then(toml::Value::as_str)
                        .unwrap_or(key);
                    if let Some(local) = name.strip_prefix("codegraph-") {
                        edges.push(local.to_owned());
                    }
                }
            }
        }
        graph.insert(
            manifest["package"]["name"]
                .as_str()
                .unwrap()
                .strip_prefix("codegraph-")
                .unwrap()
                .to_owned(),
            edges,
        );
    }
    for layer in [
        "storage", "parser", "frontend", "core", "project", "query", "output", "lsp", "watch",
        "dom",
    ] {
        let mut seen = BTreeSet::new();
        let mut stack = vec![layer];
        while let Some(package) = stack.pop() {
            if !seen.insert(package) {
                continue;
            }
            assert!(
                !matches!(
                    package,
                    "analysis" | "application" | "bridge-tauri" | "manifests"
                ) && !package.ends_with("-semantics")
                    && !package.ends_with("-lsp"),
                "{layer} reaches {package}"
            );
            stack.extend(graph[package].iter().map(String::as_str));
        }
    }
}

#[test]
fn application_delegates_language_extraction() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("crates/application/src");
    for (file, forbidden) in [
        ("callback.rs", "callback.py"),
        ("query.rs", "javascriptreact"),
        ("lib.rs", "src-tauri"),
        ("query/effects.rs", "if→raise"),
        ("query/variants.rs", "arm-call"),
        ("indexer.rs", "site-packages"),
        ("query/relations.rs", "css-variant"),
        ("query/semantic/native.rs", "Cargo.toml"),
    ] {
        assert!(
            !fs::read_to_string(root.join(file))
                .unwrap()
                .contains(forbidden),
            "{file} contains language evidence {forbidden}"
        );
    }
}
