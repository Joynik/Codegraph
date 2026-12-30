//! Exercise the host protocol without requiring a Dart SDK on Cargo test machines.
#![cfg(any(feature = "dart", feature = "dart-native"))]

use std::{fs, os::unix::fs::PermissionsExt, process::Command};

#[test]
fn native_dart_uses_selected_files_reuses_graph_and_tracks_sdk() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().canonicalize().unwrap();
    let root = home.join("app");
    let sdk = home.join("sdk");
    fs::create_dir_all(sdk.join("lib/core")).unwrap();
    fs::write(sdk.join("lib/core/core.dart"), "").unwrap();
    fs::create_dir_all(root.join("lib")).unwrap();
    fs::write(root.join("pubspec.yaml"), "name: demo\n").unwrap();
    fs::write(
        root.join("lib/a.dart"),
        "void main(){ $go(); }\nvoid $go(){}\n",
    )
    .unwrap();
    let worker = home.join("worker");
    let graph = serde_json::json!({
        "version":3,"language":"dart","workspaces":[{
            "files":["lib/a.dart"],"partial":false,
            "definitions":[
              {"at":[0,1,6],"name":"main","owner":"","end":1,"test":false},
              {"at":[0,2,6],"name":"$go","owner":"","end":2,"test":false}
            ],
            "sites":[[[0,1,6],[0,1,14],[0,2,6]]]
        }]
    });
    fs::write(
        &worker,
        format!(
            r#"#!/bin/sh
set -eu
test "$1" = --graph
test "$2" = "$PWD"
test "$DART_SDK" = "$HOME/sdk"
test "$(cat)" = '["lib/a.dart"]'
echo run >> "$HOME/runs"
echo '{graph}'
"#
        ),
    )
    .unwrap();
    fs::set_permissions(&worker, fs::Permissions::from_mode(0o700)).unwrap();
    let settings = home.join("settings.toml");
    fs::write(
        &settings,
        "[dart]\nmode='dynamic'\n[dart-dynamic]\nbackend='native'\n[dart-native]\ntimeout=15\n",
    )
    .unwrap();
    let query = |bin: &std::path::Path| {
        let out = Command::new(env!("CARGO_BIN_EXE_codegraph"))
            .current_dir(&root)
            .env("HOME", &home)
            .env("TMPDIR", &home)
            .env("CODEGRAPH_NATIVE_DART", bin)
            .env("DART_SDK", &sdk)
            .args(["callees", "main", "--lang", "dart", "--json", "--config"])
            .arg(&settings)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        String::from_utf8(out.stdout).unwrap()
    };
    for _ in 0..2 {
        let output = query(&worker);
        assert!(
            output.contains("nativegraph") && output.contains("$go"),
            "{output}"
        );
    }
    assert_eq!(fs::read_to_string(home.join("runs")).unwrap(), "run\n");
    fs::write(sdk.join("version"), "changed").unwrap();
    assert!(query(&worker).contains("nativegraph"));
    assert_eq!(fs::read_to_string(home.join("runs")).unwrap(), "run\nrun\n");
    fs::write(&settings, "[dart]\nmode='native'\n").unwrap();
    assert!(query(&worker).contains("nativegraph"));
    assert!(!query(&home.join("absent")).contains("nativegraph"));
}
