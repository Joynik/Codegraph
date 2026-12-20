#![cfg(any(feature = "rust-native", feature = "rust"))]
use serde_json::json;
use std::{fs, os::unix::fs::PermissionsExt, path::Path, process::Command};

fn run(root: &Path, args: &[&str]) -> String {
    let out = Command::new(env!("CARGO_BIN_EXE_codegraph"))
        .current_dir(root)
        .env("HOME", root.parent().unwrap())
        .env("TMPDIR", root.parent().unwrap())
        .env(
            "CODEGRAPH_NATIVE_RUST",
            root.parent().unwrap().join("worker"),
        )
        .args(args)
        .arg("--config")
        .arg(root.parent().unwrap().join("settings.toml"))
        .output()
        .unwrap();
    assert!(out.status.success(), "{:?}", out);
    String::from_utf8(out.stdout).unwrap()
}

#[test]
fn dynamic_refreshes_once_and_shares_native_without_polluting_syntax() {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().canonicalize().unwrap();
    let root = base.join("project");
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(
        root.join("Cargo.toml"),
        "[package]\nname='demo'\nversion='1.0.0'\n",
    )
    .unwrap();
    let source = root.join("src/lib.rs");
    let text = "fn foo(){ alias(); }\nfn actual(){}\nfn alias(){}\n";
    fs::write(&source, text).unwrap();
    let worker = base.join("worker");
    let doc = json!({"version":2,"language":"rust","workspaces":[{"files":["src/lib.rs"],"partial":false,"definitions":[
    {"at":[0,1,4],"name":"foo","owner":"","end":1,"test":false},
    {"at":[0,2,4],"name":"actual","owner":"","end":2,"test":false}],"sites":[[[0,1,4],[0,1,11],[0,2,4]]]}]});
    fs::write(
        &worker,
        format!("#!/bin/sh\n[ \"$1\" = --graph ] || exit 2\necho run >> ../runs\necho '{doc}'\n"),
    )
    .unwrap();
    fs::set_permissions(&worker, fs::Permissions::from_mode(0o700)).unwrap();
    let cfg = base.join("settings.toml");
    fs::write(
        &cfg,
        "[rust]\nmode='dynamic'\n[rust-dynamic]\nbackend='native'\n",
    )
    .unwrap();
    let query = ["callees", "foo", "--json"];
    for _ in 0..2 {
        let result = run(&root, &query);
        assert!(
            result.contains("nativegraph") && result.contains("actual"),
            "{result}"
        );
    }
    let runs = || {
        fs::read_to_string(base.join("runs"))
            .unwrap()
            .lines()
            .count()
    };
    assert_eq!(runs(), 1);
    fs::write(&source, format!("{text}// edit\n")).unwrap();
    assert!(run(&root, &query).contains("nativegraph"));
    assert_eq!(runs(), 2);
    fs::write(&cfg, "[rust]\nmode='native'\n").unwrap();
    assert!(run(&root, &query).contains("nativegraph"));
    run(&root, &["index", "--syntax-only"]);
    fs::write(&cfg, "[rust]\nmode='syntax'\n").unwrap();
    let fallback = run(&root, &query);
    assert!(fallback.contains("alias") && !fallback.contains("nativegraph"));
    fs::write(&cfg, "[rust]\nmode='native'\n").unwrap();
    assert!(run(&root, &query).contains("nativegraph"));
    assert_eq!(runs(), 2);
    fs::write(&worker, "#!/bin/sh\necho '{}'\n").unwrap();
    run(&root, &["index"]);
    let fallback = run(&root, &query);
    assert!(fallback.contains("alias") && !fallback.contains("nativegraph"));
    let log = root.join(".codegraph/logs/errors.jsonl");
    assert!(!log.exists());
    fs::write(&cfg, "[rust]\nmode='native'\n[logging]\nenabled=true\n").unwrap();
    run(&root, &["index"]);
    let record = fs::read_to_string(log).unwrap();
    assert!(record.contains("native_index") && !record.contains(base.to_str().unwrap()));
    fs::remove_file(worker).unwrap();
    let fallback = run(&root, &query);
    assert!(fallback.contains("alias") && !fallback.contains("nativegraph"));
}

#[test]
fn partial_workspace_survives_bridge_linking_even_without_functions() {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().canonicalize().unwrap();
    let root = base.join("probe");
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(
        root.join("Cargo.toml"),
        "[package]\nname='probe'\nversion='1.0.0'\n",
    )
    .unwrap();
    fs::write(root.join("src/lib.rs"), "pub struct T;\n").unwrap();
    let worker = base.join("worker");
    let doc = json!({"version":2,"language":"rust","workspaces":[{"files":["src/lib.rs"],"partial":true,"definitions":[],"sites":[]}]});
    fs::write(&worker, format!("#!/bin/sh\necho '{doc}'\n")).unwrap();
    fs::set_permissions(&worker, fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(base.join("settings.toml"), "[rust]\nmode='native'\n").unwrap();
    run(&root, &["index"]);
    let status: serde_json::Value =
        serde_json::from_str(&run(&root, &["index", "--status", "--json"])).unwrap();
    assert_eq!(status["languages"]["rust"]["partial_files"], 1);
    assert_eq!(status["languages"]["rust"]["state"], "partial");
}
