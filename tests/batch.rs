use std::{fs, process::Command};

fn refs(files: [&str; 2], extra: &[&str]) -> std::process::Output {
    let d = tempfile::tempdir().unwrap();
    let root = d.path();
    fs::write(
        root.join("srv.toml"),
        "analysis.python.mode='dynamic'\npython-lsp.enabled=true\npython=['python3','peer']",
    )
    .unwrap();
    fs::write(root.join("peer"), include_str!("batch_peer.py")).unwrap();
    for file in files {
        let text = match file {
            "a_single.py" => format!("a()\n#{}", "x".repeat(1495)),
            "b_single.py" => "b()\n# focus evidence".into(),
            _ => "target()\n".repeat(40),
        };
        fs::write(root.join(file), text).unwrap();
    }
    Command::new(env!("CARGO_BIN_EXE_codegraph"))
        .current_dir(root)
        .env("HOME", root)
        .env("TMPDIR", root)
        .arg("refs")
        .args(files.map(|f| format!("{f}:1:1")))
        .args([
            "--config",
            "srv.toml",
            "--idle",
            "0",
            "--compact",
            "--no-index",
        ])
        .args(extra)
        .output()
        .unwrap()
}

#[test]
fn live_batch_honors_shared_default_and_explicit_cap() {
    let files = ["a.py", "b.py"];
    let out = refs(files, &["--max-tokens", "10000"]);
    let text = String::from_utf8(out.stdout).unwrap();
    assert_eq!(text.matches("40:1").count(), 2, "{text}");
    assert!(out.status.success());
    let capped = refs(files, &["--max-tokens", "10000", "--max-results", "60"]);
    assert_eq!(capped.status.code(), Some(2));
    assert!(
        String::from_utf8(capped.stdout)
            .unwrap()
            .contains("+20 rows omitted")
    );
}

#[test]
fn focus_skips_unselected_context_before_budgeting() {
    let out = refs(
        ["a_single.py", "b_single.py"],
        &[
            "--max-tokens",
            "500",
            "--context",
            "1",
            "--focus",
            "b_single.py:1:1",
        ],
    );
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(
        text.contains("focus evidence") && !text.contains("omitted"),
        "{text}"
    );
    assert!(out.status.success());
}
