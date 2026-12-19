use serde_json::Value;
use std::{
    fs,
    os::unix::fs::{PermissionsExt, symlink},
    path::Path,
    process::{Command, Output},
};

fn run(root: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_codegraph"))
        .env("HOME", root)
        .env("TMPDIR", root)
        .current_dir(root)
        .args(args)
        .output()
        .unwrap()
}
fn project() -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    fs::write(
        d.path().join("lib.rs"),
        "fn leaf(){}\nfn hidden_caller(){leaf();}",
    )
    .unwrap();
    assert!(run(d.path(), &["init", "--index-only"]).status.success());
    d
}
fn events(p: &Path) -> Vec<Value> {
    let mut result = Vec::new();
    for f in fs::read_dir(p.join(".codegraph/journal")).unwrap() {
        let path = f.unwrap().path();
        if path.extension().is_some_and(|s| s == "jsonl") {
            assert_eq!(path.metadata().unwrap().permissions().mode() & 0o777, 0o600);
            result.extend(
                fs::read_to_string(path)
                    .unwrap()
                    .lines()
                    .map(|line| serde_json::from_str::<Value>(line).unwrap()),
            );
        }
    }
    result
}

#[test]
fn history_and_responses_require_independent_opt_ins() {
    let d = project();
    let p = d.path();
    let file = p.join(".codegraph/config.toml");
    let query = || run(p, &["impact", "leaf", "--agent"]);
    let baseline = query();
    assert!(baseline.status.success());
    fs::write(&file, "[journal]\ninclude_responses=true").unwrap();
    assert_eq!(query().stdout, baseline.stdout);
    assert!(!p.join(".codegraph/journal").exists());
    fs::write(&file, "[journal]\nenabled=true").unwrap();
    assert_eq!(query().stdout, baseline.stdout);
    let e = events(p);
    assert_eq!(e[0]["assessment"], "answered");
    assert_eq!(e[0]["targets"][0], "leaf");
    assert!(!e[0].to_string().contains("hidden_caller") && e[0].get("response").is_none());
    fs::write(&file, "[journal]\nenabled=true\ninclude_responses=true").unwrap();
    let out = query();
    let e = events(p);
    assert_eq!(e[1]["response"], String::from_utf8(out.stdout).unwrap());
    assert!(!p.join(".codegraph/logs").exists());
    assert!(run(p, &["impact", "leaf", "--safe"]).status.success());
    assert_eq!(events(p).len(), 2);
}
#[test]
fn journal_marks_partial_and_failed_queries_and_prunes_only_old_buckets() {
    let d = project();
    let p = d.path();
    fs::write(p.join(".codegraph/config.toml"), "[journal]\nenabled=true").unwrap();
    let dir = p.join(".codegraph/journal");
    fs::create_dir(&dir).unwrap();
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(dir.join("queries-1.jsonl"), "old").unwrap();
    fs::write(dir.join("keep.txt"), "keep").unwrap();
    let out = run(p, &["impact", "leaf", "unknown", "--agent"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(!dir.join("queries-1.jsonl").exists() && dir.join("keep.txt").exists());
    assert_eq!(events(p)[0]["assessment"], "partial");
    assert_eq!(
        run(p, &["impact", "leaf", "--effects", "--no-index"])
            .status
            .code(),
        Some(2)
    );
    assert_eq!(run(p, &["def", "leaf", "--effects"]).status.code(), Some(1));
    assert_eq!(events(p)[1]["assessment"], "failed");
}
#[test]
fn redirected_journal_cannot_capture_answers() {
    let d = project();
    let p = d.path();
    let other = tempfile::tempdir().unwrap();
    fs::write(
        p.join(".codegraph/config.toml"),
        "[journal]\nenabled=true\ninclude_responses=true",
    )
    .unwrap();
    symlink(other.path(), p.join(".codegraph/journal")).unwrap();
    assert!(run(p, &["impact", "leaf"]).status.success());
    assert_eq!(fs::read_dir(other.path()).unwrap().count(), 0);
}

#[test]
fn retention_uses_project_then_global_then_seven_utc_days() {
    let d = project();
    let p = d.path();
    let local = p.join(".codegraph/config.toml");
    let global = p.join(".config/codegraph/config.toml");
    let query = || run(p, &["impact", "leaf", "--agent"]);
    fs::write(&global, "[journal]\nenabled=true").unwrap();
    assert!(query().status.success());
    let day = events(p)[0]["timestamp_ms"].as_u64().unwrap() / 86_400_000;
    let bucket = |ago: u64| p.join(format!(".codegraph/journal/queries-{}.jsonl", day - ago));
    for ago in [1, 2, 3, 4, 6, 7] {
        fs::write(bucket(ago), "").unwrap();
    }
    assert!(query().status.success());
    assert!(bucket(6).exists() && !bucket(7).exists());
    fs::write(&global, "[journal]\nenabled=true\nretention_days=4").unwrap();
    assert!(query().status.success());
    assert!(bucket(3).exists() && !bucket(4).exists());
    fs::write(&local, "[journal]\nretention_days=2").unwrap();
    assert!(query().status.success());
    assert!(bucket(1).exists() && !bucket(2).exists());
    fs::write(&local, "[journal]\nretention_days=0").unwrap();
    assert!(!query().status.success() && bucket(1).exists());
}

#[test]
fn depth_boundary_is_independent_of_report_coverage() {
    let d = project();
    let p = d.path();
    fs::write(p.join(".codegraph/config.toml"), "[journal]\nenabled=true").unwrap();
    for depth in ["1", "4"] {
        let out = run(p, &["impact", "leaf", "--agent", "--depth", depth]);
        assert!(out.status.success(), "{out:?}");
    }
    run(
        p,
        &[
            "impact",
            "leaf",
            "--agent",
            "--depth",
            "1",
            "--max-results",
            "1",
        ],
    );
    let e = events(p);
    assert_eq!(e[0]["assessment"], "answered");
    assert_eq!(e[0]["reason"], "results_returned");
    assert_eq!(e[0]["depth_limit_reached"], true);
    assert_eq!(e[1]["depth_limit_reached"], false);
    assert_eq!(e[2]["assessment"], "partial");
    assert_eq!(e[2]["reason"], "output_limit");
}

#[test]
fn test_only_callers_count_as_matches() {
    let d = project();
    let p = d.path();
    fs::write(
        p.join("lib.rs"),
        "fn leaf(){}\n#[test]\nfn check(){leaf();}",
    )
    .unwrap();
    fs::write(p.join(".codegraph/config.toml"), "[journal]\nenabled=true").unwrap();
    let out = run(p, &["callers", "leaf", "--json"]);
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(report["tests"]["leaf"], 1, "{report}");
    let e = events(p);
    assert_eq!(e[0]["assessment"], "answered");
    assert_eq!(e[0]["result_rows"], 0);
    assert_eq!(e[0]["test_sites"], 1);
}

#[test]
fn safe_diagnostics_require_session_and_project_consent_and_omit_content() {
    let d = project();
    let p = d.path();
    let cfg = p.join(".codegraph/config.toml");
    let query = || {
        Command::new(env!("CARGO_BIN_EXE_codegraph"))
            .current_dir(p)
            .env("HOME", p)
            .env("TMPDIR", p)
            .env("CODEGRAPH_JOURNAL_SAFE", "1")
            .args(["impact", "leaf", "--safe", "--effects"])
            .output()
            .unwrap()
    };
    let baseline = query();
    assert!(baseline.status.success());
    assert!(!p.join(".codegraph/journal").exists());
    fs::write(
        &cfg,
        "agent=true\n[journal]\nenabled=true\ninclude_responses=true",
    )
    .unwrap();
    let out = query();
    assert_eq!(out.stdout, baseline.stdout);
    assert!(
        p.join(".codegraph/journal").is_dir(),
        "missing safe diagnostics"
    );
    let rows = events(p);
    assert_eq!(rows.len(), 1);
    let e = &rows[0];
    assert_eq!(e["safe"], true);
    assert_eq!(e["index"], "memory");
    assert_eq!(e["agent"], false);
    assert_eq!(e["assessment"], "answered");
    assert_eq!(e["exit_code"], 0);
    assert!(e.get("response").is_none() && e.get("targets").is_none());
    assert!(!e.to_string().contains("leaf") && !e.to_string().contains("hidden_caller"));
    fs::write(&cfg, "malformed config").unwrap();
    assert_eq!(query().stdout, baseline.stdout);
    assert_eq!(events(p).len(), 1);
}

#[test]
fn stale_named_caller_query_refreshes_before_contacting_unavailable_server() {
    let d = project();
    let p = d.path();
    fs::write(
        p.join("lib.rs"),
        "fn leaf(){}\n#[test]\nfn check(){leaf();}",
    )
    .unwrap();
    fs::write(
        p.join(".codegraph/config.toml"),
        "rust=['./missing']\n[journal]\nenabled=true",
    )
    .unwrap();
    let out = run(p, &["callers", "leaf", "--json"]);
    assert!(out.status.success(), "{out:?}");
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(report["tests"]["leaf"], 1);
    assert_eq!(events(p)[0]["assessment"], "answered");
}
