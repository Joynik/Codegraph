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
