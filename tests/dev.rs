use serde_json::{Value, json};
use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

fn run(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_codegraph"))
        .current_dir(dir)
        .env("HOME", dir)
        .env("TMPDIR", dir)
        .args(args)
        .output()
        .unwrap()
}
fn read(dir: &Path, args: &[&str]) -> Value {
    let result = run(dir, args);
    assert!(result.status.success(), "{result:?}");
    serde_json::from_slice(&result.stdout).unwrap()
}

#[test]
fn private_modes_do_not_appear_in_help() {
    let d = tempfile::tempdir().unwrap();
    for args in [vec![], vec!["-h"], vec!["--help"], vec!["dev", "--help"]] {
        let out = run(d.path(), &args);
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        for word in ["dev", "stats", "diff"] {
            assert!(
                !text
                    .split_whitespace()
                    .any(|s| s.trim_matches(|c: char| !c.is_alphabetic()) == word),
                "{text}"
            );
        }
    }
}

#[test]
fn stats_refreshes_without_graphify_and_counts_callbacks_separately() {
    let d = tempfile::tempdir().unwrap();
    let root = d.path().join("repo");
    fs::create_dir(&root).unwrap();
    fs::write(
        root.join("app.ts"),
        "function one(){two();two(); register(two)} function two(){one()}",
    )
    .unwrap();
    fs::write(root.join("package.json"), "{}").unwrap();
    let args = ["dev", "stats", "--root", "repo", "--json"];
    let v = read(d.path(), &args);
    assert_eq!(v["codegraph"]["functions"], 2);
    assert_eq!(v["codegraph"]["call_sites"], 3);
    assert_eq!(v["codegraph"]["callback_sites"], 1);
    assert_eq!(v["codegraph"]["directed_pairs"], 2);
    assert_eq!(v["codegraph"]["pairs"], 1);
    assert_eq!(v["codegraph"]["configs"], 1);
    fs::write(root.join("app.ts"), "function alone(){}").unwrap();
    assert_eq!(read(d.path(), &args)["codegraph"]["functions"], 1);
}

#[test]
fn diff_matches_relative_sites_and_excludes_signatures_and_duplicate_edges() {
    let d = tempfile::tempdir().unwrap();
    let root = d.path();
    fs::write(
        root.join("lib.rs"),
        "fn a(){b();b();}\nfn b(){}\ntrait T {fn run(&self);}\nfn c(){c()}",
    )
    .unwrap();
    let graph = json!({"nodes":[
        {"id":"a","label":"a()","source_file":"./lib.rs","source_location":"L1"},
        {"id":"b","label":".b()","source_file":"lib.rs","source_location":"L2"},
        {"id":"sig","label":".run()","source_file":"lib.rs","source_location":"L3"},
        {"id":"extra","label":"other()","source_file":"other.rs","source_location":"L4"}
    ],"links":[
        {"source":"b","target":"a","relation":"calls"},
        {"source":"a","target":"b","relation":"calls"},
        {"source":"b","target":"extra","relation":"calls"},
        {"source":"a","target":"extra","relation":"references"}
    ]});
    let dir = root.join("graphify-out");
    fs::create_dir(&dir).unwrap();
    let file = dir.join("graph.json");
    fs::write(&file, graph.to_string()).unwrap();
    fs::write(dir.join("needs_update"), "").unwrap();
    let v = read(root, &["dev", "diff", "difference", "--json"]);
    assert_eq!(v["graphify"]["functions"], 3);
    assert_eq!(v["graphify"]["pairs"], 2);
    assert_eq!(v["shared"]["functions"], 2);
    assert_eq!(v["shared"]["pairs"], 1);
    assert_eq!(
        v["details"]["pairs"]["codegraph_only"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        v["details"]["pairs"]["graphify_only"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert!(!v["warnings"].as_array().unwrap().is_empty());
    assert_eq!(fs::read_to_string(file).unwrap(), graph.to_string());
}

#[test]
fn absent_or_invalid_graph_is_an_error() {
    let d = tempfile::tempdir().unwrap();
    for data in [None, Some("{}"), Some("invalid")] {
        if let Some(text) = data {
            fs::write(d.path().join("other.json"), text).unwrap();
        }
        let o = run(
            d.path(),
            &["dev", "diff", "--graph", "other.json", "--json"],
        );
        assert!(!o.status.success());
        let v: Value = serde_json::from_slice(&o.stdout).unwrap();
        assert!(v["error"].as_str().unwrap().contains("other.json"));
    }
}

#[test]
fn difference_adds_both_sides_to_the_same_numeric_table() {
    let d = tempfile::tempdir().unwrap();
    fs::write(d.path().join("app.ts"), "class Local {}\nclass Shared {}").unwrap();
    fs::write(d.path().join("graph.json"),json!({"nodes":[
        {"id":"1","label":"Shared","source_file":"app.ts","source_location":"L2","_callable_class":true},
        {"id":"2","label":"Remote","source_file":"app.ts","source_location":"L3","type":"class"}
    ],"edges":[]}).to_string()).unwrap();
    let text = |args: &[&str]| {
        let o = run(d.path(), args);
        assert!(o.status.success(), "{o:?}");
        String::from_utf8(o.stdout).unwrap()
    };
    let short = text(&["dev", "diff", "--graph", "graph.json"]);
    let full = text(&["dev", "diff", "difference", "--graph", "graph.json"]);
    assert!(full.starts_with(&short));
    assert!(!short.contains("Local") && !short.contains("Remote"));
    assert!(full.contains("Local") && full.contains("Remote") && !full.contains("app.ts:2"));
}

#[test]
fn same_line_methods_keep_distinct_call_pairs() {
    let d = tempfile::tempdir().unwrap();
    fs::write(
        d.path().join("app.ts"),
        "function work(){} class A{run(){work()}} class B{run(){work()}}",
    )
    .unwrap();
    let v = read(d.path(), &["dev", "stats", "--json"]);
    assert_eq!(v["codegraph"]["functions"], 3);
    assert_eq!(v["codegraph"]["pairs"], 2);
}

#[test]
fn commonjs_functions_own_their_calls() {
    let d = tempfile::tempdir().unwrap();
    for (i, stmt) in [
        "exports.activate = function activate(){run()}",
        "module.exports.start = () => run()",
        "module.exports = function boot(){run()}",
        "module.exports = { init: function(){run()} }",
        "module.exports = () => run()",
    ]
    .iter()
    .enumerate()
    {
        fs::write(
            d.path().join("app.js"),
            format!("function run(){{}}; other.foo = () => 0; {stmt}"),
        )
        .unwrap();
        let v = read(d.path(), &["dev", "stats", "--json"]);
        assert_eq!(v["codegraph"]["functions"], 2, "case {i}");
        assert_eq!(v["codegraph"]["pairs"], 1, "case {i}");
    }
}

#[test]
fn diff_separates_test_pairs_and_indirect_paths() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    fs::write(
        p.join("app.py"),
        "def a(): pass\ndef now(cb): return cb()\ndef b(): now(lambda: a())\n",
    )
    .unwrap();
    fs::write(
        p.join("test_app.py"),
        "from app import a\ndef check(): a()\n",
    )
    .unwrap();
    fs::write(p.join("g.json"),json!({"nodes":[
 {"id":"a","label":"a()","source_file":"app.py","source_location":"L1"},
 {"id":"b","label":"b()","source_file":"app.py","source_location":"L3"},
 {"id":"t","label":"check()","source_file":"test_app.py","source_location":"L2"}],
 "links":[{"source":"a","target":"t","relation":"calls"},{"source":"b","target":"a","relation":"calls"}]}).to_string()).unwrap();
    let v = read(
        p,
        &["dev", "diff", "difference", "--graph", "g.json", "--json"],
    );
    assert_eq!(v["shared"]["test_pairs"], 1);
    assert_eq!(v["shared"]["main_pairs"], 0);
    assert_eq!(v["shared"]["pairs"], 1);
    assert_eq!(v["shared"]["effective_pairs"], 2);
    assert_eq!(v["codegraph"]["immediate_pairs"], 1);
    assert_eq!(v["codegraph"]["callback_pairs"], 1);
    assert_eq!(
        v["details"]["main_pairs"]["graphify_only"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn diagnostics_distinguish_unfinished_source_and_fragment_budget() {
    let d = tempfile::tempdir().unwrap();
    fs::write(d.path().join("broken.js"), "function incomplete(){\n").unwrap();
    fs::write(
        d.path().join("large.html"),
        format!("<textarea><b>{}</b></textarea>", "x".repeat(65536)),
    )
    .unwrap();
    let v = read(d.path(), &["dev", "stats", "--json"]);
    assert_eq!(v["codegraph"]["incomplete.syntax"], 1);
    assert_eq!(v["codegraph"]["incomplete.fragment_limit"], 1);
    assert!(
        v["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|w| w.as_str().unwrap().contains("broken.js: syntax error at"))
    );
}

#[test]
fn conditional_fields_recover_calls_without_changing_item_attributes() {
    let d = tempfile::tempdir().unwrap();
    let root = d.path();
    let path = root.join("lib.rs");
    let source = r##"fn leaf() {}
fn dispatch(x: Choice) {
    match x {
        Choice::One => leaf(),
        Choice::Two {
            #[cfg(feature = "é")]
            value,
            #[cfg(any(test, feature = "other"))]
            other,
        } => leaf(),
    }
}
#[cfg(test)]
fn test_only() { leaf(); }
fn later() { dispatch(todo!()); }
"##
    .replace('\n', "\r\n");
    fs::write(&path, &source).unwrap();
    let stats = read(root, &["dev", "stats", "--json"]);
    assert_eq!(stats["codegraph"]["incomplete_files"], 0, "{stats}");
    assert_eq!(stats["codegraph"]["functions"], 4);
    assert_eq!(stats["codegraph"]["main_pairs"], 2);
    assert_eq!(stats["codegraph"]["test_pairs"], 1);
    assert_eq!(stats["recoveries"][0]["line"], 6);
    assert_eq!(stats["recoveries"][0]["column"], 13);
    assert_eq!(fs::read_to_string(&path).unwrap(), source);

    // An independent syntax error must survive recovery of the match.
    fs::write(&path, format!("{source}fn broken() {{ let x = ; }}")).unwrap();
    let partial = read(root, &["dev", "stats", "--json"]);
    assert_eq!(partial["codegraph"]["incomplete_files"], 1, "{partial}");
    assert_eq!(partial["codegraph"]["main_pairs"], 2, "{partial}");
    assert_eq!(partial["recoveries"][0]["line"], 6, "{partial}");
    assert!(
        partial["warnings"][0]
            .as_str()
            .unwrap()
            .contains("syntax error at 16:")
    );
}

#[test]
fn malformed_attribute_and_literal_do_not_hide_syntax_errors() {
    let d = tempfile::tempdir().unwrap();
    for source in [
        "fn bad(x:X){let X { #[cfg(any(test)] y } = x;}",
        "fn bad(){ let text = \"#[cfg(test)]\"; let y = ; }",
        "fn bad(){ /* #[cfg(test)] */ let y = ; }",
    ] {
        fs::write(d.path().join("lib.rs"), source).unwrap();
        let stats = read(d.path(), &["dev", "stats", "--json"]);
        assert_eq!(stats["codegraph"]["incomplete_files"], 1, "{stats}");
        assert_eq!(stats["recoveries"], json!([]));
    }
}

#[test]
fn old_marker_requires_matching_commit_and_source_manifest() {
    let d = tempfile::tempdir().unwrap();
    let root = d.path();
    let git = |args: &[&str]| {
        let o = Command::new("git")
            .current_dir(root)
            .env("HOME", root)
            .args([
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.invalid",
                "-c",
                "core.hooksPath=/dev/null",
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(o.status.success(), "{o:?}");
        String::from_utf8(o.stdout).unwrap().trim().to_owned()
    };
    git(&["init", "-q"]);
    let path = root.join("lib.rs");
    fs::write(&path, "fn one(){}").unwrap();
    git(&["add", "lib.rs"]);
    git(&["commit", "-qm", "fixture"]);
    let revision = git(&["rev-parse", "HEAD"]);
    let dir = root.join("graphify-out");
    fs::create_dir(&dir).unwrap();
    let marker = dir.join("needs_update");
    fs::File::create(&marker)
        .unwrap()
        .set_modified(std::time::UNIX_EPOCH)
        .unwrap();
    let mtime = path
        .metadata()
        .unwrap()
        .modified()
        .unwrap()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs_f64();
    let write_graph = |rev: &str| {
        fs::write(
            dir.join("graph.json"),
            json!({"nodes":[],"links":[],"built_at_commit":rev}).to_string(),
        )
        .unwrap()
    };
    let warned = || {
        read(root, &["dev", "diff", "--json"])["warnings"]
            .to_string()
            .contains("needs_update")
    };
    write_graph(&revision);
    assert!(warned());
    fs::write(
        dir.join("manifest.json"),
        json!({"lib.rs":{"mtime":mtime}}).to_string(),
    )
    .unwrap();
    assert!(!warned());
    write_graph("other");
    assert!(warned());
    write_graph(&revision);
    fs::write(&path, "fn changed() {}").unwrap();
    assert!(warned());
    assert!(marker.is_file());
}

#[test]
fn compare_decorators_without_reassigning_stale_symbols() {
    let d = tempfile::tempdir().unwrap();
    fs::write(
        d.path().join("Item.swift"),
        "@MainActor\nfinal class Item {}\n",
    )
    .unwrap();
    fs::write(
        d.path().join("app.py"),
        "@mark\ndef emit(): pass\n\ndef moved(): pass\n",
    )
    .unwrap();
    let export = json!({"nodes":[
        {"id":"1","source_file":"Item.swift","source_location":"L1","label":"Item","type":"class"},
        {"id":"2","source_file":"app.py","source_location":"L1","label":"emit()"},
        {"id":"3","source_file":"app.py","source_location":"L3","label":"moved()"},
        {"id":"4","source_file":"app.py","source_location":"L99","label":"deleted()"}
    ],"links":[]});
    fs::write(d.path().join("export.json"), export.to_string()).unwrap();
    let v = read(
        d.path(),
        &[
            "dev",
            "diff",
            "difference",
            "--graph",
            "export.json",
            "--json",
        ],
    );
    assert_eq!(v["shared"]["types"], 1);
    assert_eq!(v["shared"]["functions"], 1);
    let warnings = v["warnings"].to_string();
    assert!(
        warnings.contains("deleted") && warnings.contains("moved"),
        "{warnings}"
    );
    assert_eq!(
        v["details"]["functions"]["graphify_only"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
}
