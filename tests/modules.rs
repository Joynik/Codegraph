//! Compatibility across the library boundary and the installed executables.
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
