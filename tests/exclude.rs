use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

fn run(p: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_codegraph"))
        .current_dir(p)
        .env("HOME", p)
        .env("TMPDIR", p)
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn exclusions_prune_both_search_and_a_preexisting_index() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().canonicalize().unwrap();
    for file in [
        "keep.rs",
        "old/sub/legacy.rs",
        "tools/skip.rs",
        "a.generated.rs",
        "tools/keep.rs",
        "tools/old/live.rs",
    ] {
        let path = p.join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, "fn duplicate(){}").unwrap();
    }
    assert!(run(&p, &["init", "--index-only"]).status.success());
    let config = p.join(".codegraph/config.toml");
    let local = fs::read_to_string(&config).unwrap();
    assert!(local.lines().any(|line| line == "[exclude]"));
    fs::write(
        &config,
        "[exclude]\npaths=['/old/', 'skip.rs', '*.generated.rs']",
    )
    .unwrap();
    fs::write(
        p.join(".codegraph/index.toml"),
        "include=['old/sub/legacy.rs']",
    )
    .unwrap();
    assert!(codegraph::Index::current(&p).is_err());
    let out = run(&p, &["index", "--syntax-only"]);
    assert!(out.status.success(), "{out:?}");
    let idx = codegraph::Index::current(&p).unwrap();
    assert_eq!(
        idx.sources().collect::<Vec<_>>(),
        [
            Path::new("keep.rs"),
            Path::new("tools/keep.rs"),
            Path::new("tools/old/live.rs")
        ]
    );
    assert_eq!(idx.graph().unwrap().definitions().count(), 3);
    let out = run(&p, &["def", "old/sub/legacy.rs:1:4", "--no-index"]);
    assert!(
        !out.status.success() && String::from_utf8_lossy(&out.stderr).contains("excluded"),
        "{out:?}"
    );
    fs::write(config, local).unwrap();
    assert!(run(&p, &["index", "--syntax-only"]).status.success());
    assert_eq!(codegraph::Index::current(&p).unwrap().sources().count(), 6);
}

#[test]
fn live_references_cannot_reintroduce_an_excluded_file() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    fs::write(p.join("entry.py"), "  start\n").unwrap();
    fs::write(p.join("sample.py"), "  a\n  b\n  c\n  hidden\n").unwrap();
    assert!(run(p, &["init", "--index-only"]).status.success());
    let entry = format!(
        "python=['python3','{}/tests/server.py','normal']\n",
        env!("CARGO_MANIFEST_DIR")
    );
    let file = p.join(".codegraph/config.toml");
    fs::write(&file, &entry).unwrap();
    let query = || {
        let out = run(p, &["refs", "entry.py:1:3", "--no-index", "--idle", "0"]);
        assert!(out.status.success(), "{out:?}");
        String::from_utf8(out.stdout).unwrap()
    };
    assert!(query().contains("sample.py"));
    fs::write(file, format!("{entry}[exclude]\npaths=['sample.py']")).unwrap();
    let filtered = query();
    assert!(
        !filtered.contains("sample.py") && !filtered.contains("hidden"),
        "{filtered}"
    );
}

#[test]
fn project_index_includes_cannot_override_hard_exclusions() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().canonicalize().unwrap();
    fs::create_dir(p.join("build")).unwrap();
    fs::write(p.join("build/keep.rs"), "fn visible(){}").unwrap();
    fs::write(p.join("build/drop.rs"), "fn hidden(){}").unwrap();
    assert!(run(&p, &["init", "--index-only"]).status.success());
    fs::write(
        p.join(".codegraph/config.toml"),
        "[index]\ninclude=['/build/*.rs']\n[exclude]\npaths=['/build/drop.rs']",
    )
    .unwrap();
    assert!(run(&p, &["index", "--syntax-only"]).status.success());
    let i = codegraph::Index::current(&p).unwrap();
    assert_eq!(
        i.sources().collect::<Vec<_>>(),
        [Path::new("build/keep.rs")]
    );
}

#[test]
fn global_exclusions_survive_local_changes_and_filter_existing_indexes() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    for file in [
        "legacy/a.py",
        "archive/b.py",
        "env/keep.py",
        "tools/sub/drop.py",
    ] {
        let path = p.join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, "def sample(): pass").unwrap();
    }
    assert!(run(p, &["init", "--index-only"]).status.success());
    let global = p.join(".config/codegraph/config.toml");
    let local = p.join(".codegraph/config.toml");
    let files = || {
        let out = run(p, &["index", "--syntax-only"]);
        assert!(out.status.success(), "{out:?}");
        let out = run(p, &["index", "--status", "--json"]);
        let status: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        status["languages"]["python"]["files"].as_u64().unwrap()
    };
    assert_eq!(files(), 4);
    fs::write(&global, "[exclude]\npaths=['legacy/', '*.bak', 'drop.py']").unwrap();
    fs::write(&local, "[exclude]\npaths=['archive/', 'drop.py']").unwrap();
    assert_eq!(files(), 1);
    for file in ["archive/b.py", "legacy/a.py", "tools/sub/drop.py"] {
        let out = run(p, &["def", &format!("{file}:1:5"), "--no-index"]);
        assert!(
            String::from_utf8_lossy(&out.stderr).contains("excluded"),
            "{out:?}"
        );
    }
    fs::write(local, "[exclude]\npaths=[]").unwrap();
    assert_eq!(files(), 2);
    fs::write(global, "[exclude]\npaths=[]").unwrap();
    assert_eq!(files(), 4);
}

#[test]
fn language_defaults_ignore_nested_packages_and_custom_virtualenvs() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().canonicalize().unwrap();
    for dir in [
        "node_modules",
        ".venv",
        "venv",
        "__pycache__",
        ".mypy_cache",
        ".ruff_cache",
        ".pytest_cache",
        ".custom_cache",
        "target",
        "custom-env",
        "env",
    ] {
        let sub = p.join("pkg").join(dir);
        fs::create_dir_all(&sub).unwrap();
        fs::write(sub.join("sample.py"), "def sample(): pass").unwrap();
    }
    fs::write(p.join("pkg/custom-env/pyvenv.cfg"), "version=3.13").unwrap();
    assert!(run(&p, &["init", "--index-only"]).status.success());
    let i = codegraph::Index::current(&p).unwrap();
    assert_eq!(
        i.sources().collect::<Vec<_>>(),
        [Path::new("pkg/env/sample.py")]
    );
    for dir in [
        "node_modules",
        ".custom_cache",
        "custom-env",
        "__pycache__",
        "venv",
    ] {
        let out = run(
            &p,
            &["def", &format!("pkg/{dir}/sample.py:1:5"), "--no-index"],
        );
        assert!(
            String::from_utf8_lossy(&out.stderr).contains("excluded"),
            "{out:?}"
        );
    }
}
