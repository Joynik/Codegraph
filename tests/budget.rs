use std::{fs, process::Command};
#[test]
fn budget_skips_recover_after_removing_a_different_file() {
    let d = tempfile::tempdir().unwrap();
    let root = d.path().canonicalize().unwrap();
    let index = || {
        let out = Command::new(env!("CARGO_BIN_EXE_codegraph"))
            .current_dir(&root)
            .env("HOME", &root)
            .env("TMPDIR", &root)
            .env("CODEGRAPH_INDEX_INPUT_MIB", "1")
            .args(["index", "--syntax-only"])
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
    };
    for file in ["a.rs", "b.rs"] {
        fs::write(
            root.join(file),
            format!("fn kept(){{}} //{}", "x".repeat(610000)),
        )
        .unwrap();
    }
    index();
    fs::remove_file(root.join("a.rs")).unwrap();
    index();
    let result = Command::new(env!("CARGO_BIN_EXE_codegraph"))
        .current_dir(&root)
        .env("HOME", &root)
        .env("TMPDIR", &root)
        .env("CODEGRAPH_INDEX_INPUT_MIB", "1")
        .args(["index", "--status", "--json"])
        .output()
        .unwrap();
    let status: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(status["skipped"], 0, "{status}");
}
