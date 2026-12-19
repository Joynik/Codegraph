use std::{fs, path::Path, process::Command};

const LONG: &str = env!("CARGO_BIN_EXE_codegraph");
const SHORT: &str = env!("CARGO_BIN_EXE_cg");

fn invoke(root: &Path, bin: &str, args: &[&str]) -> (i32, String) {
    let o = Command::new(bin)
        .current_dir(root)
        .env("HOME", root)
        .env("TMPDIR", root)
        .args(args)
        .output()
        .unwrap();
    assert!(o.status.success() || o.status.code() == Some(2), "{o:?}");
    (
        o.status.code().unwrap(),
        String::from_utf8(o.stdout).unwrap(),
    )
}

#[test]
fn short_entry_preserves_management_and_json() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    assert_eq!(invoke(p, SHORT, &["-V"]), invoke(p, LONG, &["-V"]));
    for args in [&[][..], &["-h"], &["--help"]] {
        assert!(invoke(p, SHORT, args).1.contains("cg defaults"));
    }
    fs::write(p.join("file.rs"), "fn leaf(){} fn branch(){leaf()}").unwrap();
    assert_eq!(invoke(p, SHORT, &["init", "--index-only"]).0, 0);
    for args in [
        &["index", "--status", "--json"][..],
        &["impact", "leaf", "--json", "--safe"],
    ] {
        assert_eq!(invoke(p, SHORT, args), invoke(p, LONG, args));
    }
}

#[test]
fn short_text_defaults_work_for_both_launchers() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    let link = p.join("cg");
    std::os::unix::fs::symlink(LONG, &link).unwrap();
    let mut text = "fn leaf(){}\n".to_string();
    for n in 0..60 {
        text.push_str(&format!("fn caller_{n}_{}(){{leaf()}}\n", "x".repeat(112)));
    }
    fs::write(p.join("file.rs"), text).unwrap();
    let expected = invoke(
        p,
        LONG,
        &[
            "impact",
            "leaf",
            "--safe",
            "--compact",
            "--max-tokens",
            "2000",
        ],
    );
    assert_eq!(expected.0, 2);
    assert!(expected.1.len() <= 6000 && expected.1.contains("omitted"));
    for binary in [SHORT, link.to_str().unwrap()] {
        assert_eq!(invoke(p, binary, &["impact", "leaf", "--safe"]), expected);
        let expanded = invoke(
            p,
            binary,
            &["callers", "leaf", "--safe", "--max-tokens", "10000"],
        );
        assert_eq!(expanded.0, 0);
        assert!(expanded.1.len() > 6000);
    }
}

#[test]
fn short_refs_and_callees_match_explicit_compact_queries() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    fs::write(p.join("sample.py"), "😀a\n😀b\n😀c\n😀d\n").unwrap();
    fs::write(
        p.join("server.toml"),
        format!(
            "analysis.python.mode='dynamic'\npython-lsp.enabled=true\npython=['python3','{}/tests/server.py','normal']",
            env!("CARGO_MANIFEST_DIR")
        ),
    )
    .unwrap();
    fs::write(p.join("lib.rs"), "fn leaf(){} fn caller(){leaf()}").unwrap();
    for mut args in [
        vec![
            "refs",
            "sample.py:1:2",
            "--no-index",
            "--config",
            "server.toml",
        ],
        vec!["callees", "caller", "--safe", "--context", "1"],
    ] {
        let actual = invoke(p, SHORT, &args);
        assert_eq!(actual.0, 0);
        assert_ne!(actual, invoke(p, LONG, &args));
        args.extend(["--compact", "--max-tokens", "2000"]);
        assert_eq!(actual, invoke(p, LONG, &args));
    }
}

#[test]
fn conflict_hint_keeps_safe_and_quotes_targets_without_running_a_query() {
    let root = tempfile::tempdir().unwrap();
    for (bin, flags, expected) in [
        (
            LONG,
            vec!["--safe", "--no-index"],
            "codegraph impact 'a b' --effects --safe",
        ),
        (SHORT, vec!["--no-index"], "cg impact 'a b' --effects"),
    ] {
        let output = Command::new(bin)
            .current_dir(root.path())
            .env("HOME", root.path())
            .env("TMPDIR", root.path())
            .args(["impact", "a b", "--effects"])
            .args(flags)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2));
        let err = String::from_utf8(output.stderr).unwrap();
        assert!(err.contains(&format!("Try: {expected}\n")), "{err}");
        assert!(output.stdout.is_empty());
        assert!(!root.path().join(".codegraph").exists());
    }
}
