use std::{
    fs,
    path::Path,
    process::{Command, Output},
};
fn run(root: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_codegraph"))
        .current_dir(root)
        .env("HOME", root)
        .env("TMPDIR", root)
        .args(args)
        .output()
        .unwrap()
}
fn ok(out: Output) -> String {
    assert!(out.status.success(), "{out:?}");
    String::from_utf8(out.stdout).unwrap()
}
#[test]
fn stalled_reference_request_keeps_completed_callers() {
    let d = tempfile::tempdir().unwrap();
    let root = d.path();
    fs::write(root.join("lib.rs"), "fn leaf(){}\nfn parent(){leaf()}").unwrap();
    // This peer serves the hierarchy and never answers references.
    fs::write(
        root.join("config.toml"),
        format!(
            "rust=['python3','{}/tests/scope_peer.py']",
            env!("CARGO_MANIFEST_DIR")
        ),
    )
    .unwrap();
    ok(run(root, &["index"]));
    let start = std::time::Instant::now();
    let out = run(
        root,
        &[
            "impact",
            "lib.rs:1:4",
            "--config",
            "config.toml",
            "--timeout",
            "8",
            "--rpc-timeout",
            "1",
            "--json",
        ],
    );
    assert!(start.elapsed().as_secs() < 5);
    let body = String::from_utf8_lossy(&out.stdout);
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    assert!(
        body.contains("parent")
            && body.contains("textDocument/references")
            && body.contains("timeout"),
        "{out:?}"
    );
}
