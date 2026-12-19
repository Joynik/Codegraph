use std::{
    fs,
    path::PathBuf,
    process::Command,
    time::{Duration, Instant},
};
use tempfile::TempDir;

struct Fixture {
    dir: TempDir,
    root: PathBuf,
}
impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("project");
        fs::create_dir(&root).unwrap();
        Self { dir, root }
    }
    fn cmd(&self, bin: &str) -> Command {
        let mut cmd = Command::new(bin);
        cmd.current_dir(&self.root)
            .env("HOME", self.dir.path())
            .env("TMPDIR", self.dir.path());
        cmd
    }
    fn index(&self) -> String {
        let output = self
            .cmd(env!("CARGO_BIN_EXE_codegraph"))
            .arg("index")
            .output()
            .unwrap();
        assert!(output.status.success(), "{:?}", output);
        String::from_utf8(output.stdout).unwrap()
    }
    fn cache(&self) -> Option<PathBuf> {
        fs::read_dir(self.dir.path())
            .unwrap()
            .filter_map(Result::ok)
            .map(|e| e.path().join("sources"))
            .find(|p| p.is_file())
    }
    fn query(&self, symbol: &str, skip: bool) -> String {
        let mut cmd = self.cmd(env!("CARGO_BIN_EXE_codegraph"));
        if skip {
            cmd.arg("--no-index");
        }
        let result = cmd.args(["def", symbol, "--json"]).output().unwrap();
        assert_eq!(result.status.code(), Some(2), "{result:?}");
        String::from_utf8(result.stdout).unwrap()
    }
    fn git(&self, args: &[&str]) {
        let result = self
            .cmd("git")
            .args([
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=test@example.invalid",
                "-c",
                "commit.gpgsign=false",
                "-c",
                "core.hooksPath=/dev/null",
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(result.status.success(), "{result:?}");
    }
}
#[test]
fn first_query_builds_in_background_unless_disabled() {
    let f = Fixture::new();
    fs::write(f.root.join("main.rs"), "fn hello() {}").unwrap();
    let expected = f.query("missing", true);
    assert!(expected.contains("no matching source"));
    assert!(f.cache().is_none());
    assert_eq!(f.query("missing", false), expected);
    let until = Instant::now() + Duration::from_secs(5);
    while f.cache().is_none() {
        assert!(Instant::now() < until, "no background publication");
        std::thread::yield_now();
    }
    assert!(f.index().starts_with("current"));
}
#[test]
fn incremental_edits_additions_renames_and_deletions() {
    let f = Fixture::new();
    fs::write(f.root.join("main.rs"), "fn hello() {}").unwrap();
    let py = f.root.join("main.py");
    fs::write(&py, "def world(): pass").unwrap();
    assert!(f.index().contains("updated=2"));
    assert!(f.index().contains("updated=0"));
    fs::write(&py, "def hello(): pass").unwrap();
    assert!(f.index().contains("updated=1"));
    assert!(f.query("hello", false).contains("multiple candidate"));
    let js = f.root.join("init.mjs");
    fs::write(&js, "export function hello() {}").unwrap();
    assert!(f.index().contains("files=3 updated=1"));
    fs::remove_file(py).unwrap();
    fs::rename(&js, f.root.join("new.jsx")).unwrap();
    assert!(f.index().contains("files=2 updated=1"));
    assert_eq!(f.query("hello", false), f.query("hello", true));
}
#[test]
fn switched_revision_and_uncommitted_sources_are_visible() {
    let f = Fixture::new();
    f.git(&["init", "-b", "primary"]);
    fs::write(f.root.join("main.rs"), "fn shared_name() {}").unwrap();
    f.git(&["add", "."]);
    f.git(&["commit", "-m", "first"]);
    f.git(&["switch", "-c", "alternate"]);
    f.git(&["commit", "--allow-empty", "-m", "next"]);
    assert!(!f.index().contains("git=none"));
    f.git(&["switch", "primary"]);
    assert!(f.index().contains("ready files=1 updated=0"));
    fs::write(f.root.join("new.cjs"), "function shared_name() {}").unwrap();
    assert!(f.query("shared_name", false).contains("multiple candidate"));
    f.index();
    assert!(f.query("shared_name", false).contains("multiple candidate"));
}
#[test]
fn corrupted_index_recovers_and_preserves_unicode_and_short_names() {
    let f = Fixture::new();
    fs::write(f.root.join("main.js"), "function x() {} function імʼя() {}").unwrap();
    fs::write(f.root.join("main.py"), "def x(): pass\ndef імʼя(): pass").unwrap();
    f.index();
    fs::write(f.cache().unwrap(), b"broken").unwrap();
    assert!(f.index().contains("updated=2"));
    for name in ["x", "імʼя"] {
        assert!(f.query(name, false).contains("multiple candidate"));
        assert_eq!(f.query(name, false), f.query(name, true));
    }
}
#[test]
fn concurrent_workers_publish_one_complete_snapshot() {
    let f = Fixture::new();
    fs::write(f.root.join("main.js"), "function hello() {}").unwrap();
    let workers: Vec<_> = (0..4)
        .map(|_| {
            f.cmd(env!("CARGO_BIN_EXE_codegraph"))
                .arg("index")
                .stdout(std::process::Stdio::piped())
                .spawn()
                .unwrap()
        })
        .collect();
    let mut writes = 0;
    for worker in workers {
        let output = worker.wait_with_output().unwrap();
        assert!(output.status.success());
        writes += usize::from(output.stdout.starts_with(b"ready"));
    }
    assert_eq!(writes, 1);
    assert!(f.index().starts_with("current"));
}

#[test]
fn start_watches_saved_sources_and_reuses_initialized_server() {
    let f = Fixture::new();
    let sample = f.root.join("sample.py");
    fs::write(&sample, "😀a\n😀b\n😀c\n😀d\n").unwrap();
    fs::write(
        f.root.join("config.toml"),
        format!(
            "analysis.python.mode='dynamic'\npython-lsp.enabled=true\npython = ['python3', '{}/tests/server.py', 'normal']",
            env!("CARGO_MANIFEST_DIR")
        ),
    )
    .unwrap();
    let run = |args: &[&str]| {
        let result = f
            .cmd(env!("CARGO_BIN_EXE_codegraph"))
            .args(["--config", "config.toml", "--idle", "3"])
            .args(args)
            .output()
            .unwrap();
        assert!(result.status.success(), "{result:?}");
    };
    run(&["start"]);
    let before = fs::read(f.cache().unwrap()).unwrap();
    let starts = f.root.join("starts");
    let first = fs::read_to_string(&starts).unwrap();
    run(&["refs", "sample.py:1:2"]);
    assert_eq!(first, fs::read_to_string(&starts).unwrap());
    fs::write(&sample, "😀a\n😀b\n😀c\n😀d\n# edited\n").unwrap();
    let until = Instant::now() + Duration::from_secs(5);
    while fs::read(f.cache().unwrap()).unwrap() == before {
        assert!(
            Instant::now() < until,
            "watcher did not publish changed sources"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    run(&["refs", "sample.py:1:2"]);
    assert_eq!(fs::read_to_string(starts).unwrap().lines().count(), 2);
}

#[test]
fn indexed_lookup_does_not_run_git() {
    use std::os::unix::fs::PermissionsExt;
    let f = Fixture::new();
    f.git(&["init"]);
    fs::write(f.root.join("lib.rs"), "fn example() {}").unwrap();
    f.index();
    let git = f.dir.path().join("git");
    fs::write(&git, "#!/bin/sh\necho called >> invoked\nexit 1\n").unwrap();
    fs::set_permissions(git, fs::Permissions::from_mode(0o755)).unwrap();
    let output = f
        .cmd(env!("CARGO_BIN_EXE_codegraph"))
        .env("PATH", f.dir.path())
        .args(["def", "missing"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert!(!f.root.join("invoked").exists());
}
#[test]
fn start_detects_mixed_languages_and_honors_explicit_selection() {
    let f = Fixture::new();
    fs::write(f.root.join("app.ts"), "function example(){}").unwrap();
    fs::write(f.root.join("util.js"), "function util(){}").unwrap();
    fs::write(f.root.join("example.py"), "def example(): pass").unwrap();
    fs::write(f.root.join("app.swift"), "func example(){}").unwrap();
    let peer = format!(
        "['python3','{}/tests/server.py','normal']",
        env!("CARGO_MANIFEST_DIR")
    );
    fs::write(
        f.root.join("config.toml"),
        format!("analysis.python.mode='dynamic'\npython-lsp.enabled=true\nanalysis.typescript.mode='dynamic'\njavascript-lsp.enabled=true\npython={peer}\ntypescript={peer}"),
    )
    .unwrap();
    let start = |args: &[&str]| {
        let o = f
            .cmd(env!("CARGO_BIN_EXE_codegraph"))
            .args(["start", "--config", "config.toml", "--idle", "1", "--json"])
            .args(args)
            .output()
            .unwrap();
        assert!(o.status.success(), "{o:?}");
        serde_json::from_slice::<serde_json::Value>(&o.stdout).unwrap()
    };
    assert_eq!(start(&["--lang", "python"])["lang"], "python");
    let all = start(&[]);
    assert_eq!(all.as_array().unwrap().len(), 2);
    assert_eq!(all[0]["lang"], "python");
    assert_eq!(all[1]["lang"], "typescript");
    assert!(f.cache().is_some());
}

#[test]
fn start_and_watch_share_multiple_roots_for_the_same_language() {
    let f = Fixture::new();
    for dir in ["one", "two"] {
        let root = f.root.join(dir);
        fs::create_dir(&root).unwrap();
        fs::write(root.join("Cargo.toml"), "").unwrap();
        fs::write(root.join("lib.rs"), "fn example() {}").unwrap();
    }
    for command in ["start", "watch"] {
        let o = f
            .cmd(env!("CARGO_BIN_EXE_codegraph"))
            .args([command, "--json", "--idle", "5"])
            .output()
            .unwrap();
        assert!(o.status.success(), "{o:?}");
        let rows: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
        assert_eq!(rows.as_array().unwrap().len(), 2);
        for (i, dir) in ["one", "two"].iter().enumerate() {
            assert!(rows[i]["root"].as_str().unwrap().ends_with(dir));
            assert_eq!(rows[i]["lang"], "rust");
            assert_eq!(rows[i]["ready"], true);
        }
    }
    assert!(
        f.cmd(env!("CARGO_BIN_EXE_codegraph"))
            .args(["stop", "--all"])
            .output()
            .unwrap()
            .status
            .success()
    );
}
#[test]
fn confirmed_call_tree_survives_process_exit_but_not_input_changes() {
    let f = Fixture::new();
    let write = |file: &str, text: &str| fs::write(f.root.join(file), text).unwrap();
    write("sample.py", "😀a\n😀b\n😀c\n😀d\n");
    write(
        "config.toml",
        &format!(
            "analysis.python.mode='dynamic'\npython-lsp.enabled=true\npython=['python3','{}/tests/server.py','normal']",
            env!("CARGO_MANIFEST_DIR")
        ),
    );
    f.index();
    let run = |more: &[&str]| {
        let out = f
            .cmd(env!("CARGO_BIN_EXE_codegraph"))
            .args([
                "callers",
                "sample.py:1:2",
                "--json",
                "--idle",
                "0",
                "--config",
                "config.toml",
            ])
            .args(more)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        out.stdout
    };
    let starts = || {
        fs::read_to_string(f.root.join("starts"))
            .unwrap()
            .lines()
            .count()
    };
    let first = run(&[]);
    assert_eq!(first, run(&[]));
    assert_eq!(starts(), 1);
    write("pyproject.toml", "[tool.test]");
    run(&[]);
    assert_eq!(starts(), 2);
    write("sample.py", "😀a\n😀b\n😀c\n😀d\n# changed");
    f.index();
    run(&[]);
    assert_eq!(starts(), 3);
    run(&["--no-index"]);
    assert_eq!(starts(), 4);
}

#[test]
fn cached_and_live_callers_merge_in_order_and_ignore_corruption() {
    let f = Fixture::new();
    fs::write(f.root.join("sample.py"), "😀a\n😀b\n😀c\n😀d\n").unwrap();
    fs::write(
        f.root.join("config.toml"),
        format!(
            "analysis.python.mode='dynamic'\npython-lsp.enabled=true\npython=['python3','{}/tests/server.py','normal']",
            env!("CARGO_MANIFEST_DIR")
        ),
    )
    .unwrap();
    f.index();
    let run = |targets: &[&str]| {
        let o = f
            .cmd(env!("CARGO_BIN_EXE_codegraph"))
            .arg("callers")
            .args(targets)
            .args(["--config", "config.toml", "--json", "--timings"])
            .output()
            .unwrap();
        assert!(o.status.success(), "{o:?}");
        (
            serde_json::from_slice::<serde_json::Value>(&o.stdout).unwrap(),
            String::from_utf8(o.stderr).unwrap(),
        )
    };
    let a = "sample.py:1:2";
    let b = "sample.py:2:2";
    let (first, _) = run(&[a]);
    for file in fs::read_dir(f.cache().unwrap().parent().unwrap())
        .unwrap()
        .flatten()
    {
        if file.file_name().to_string_lossy().starts_with("tree-") {
            fs::write(file.path(), b"incomplete").unwrap();
        }
    }
    let (restored, log) = run(&[a]);
    assert!(log.contains("live_targets=1"));
    assert_eq!(first, restored);
    let (mixed, log) = run(&[a, b]);
    assert!(log.contains("cached_trees=1 live_targets=1"), "{log}");
    let rows = mixed["rows"].as_array().unwrap();
    assert_eq!(rows.first().unwrap()["target"], a);
    assert_eq!(rows.last().unwrap()["target"], b);
}

fn excluded_position_after_edit(path: &str, warm: bool) {
    let f = Fixture::new();
    let source = f.root.join(path);
    fs::create_dir_all(source.parent().unwrap()).unwrap();
    fs::write(
        f.root.join("config.toml"),
        format!(
            "analysis.python.mode='dynamic'\npython-lsp.enabled=true\npython=['python3','{}/tests/scope_peer.py']",
            env!("CARGO_MANIFEST_DIR")
        ),
    )
    .unwrap();
    let edit =
        |name: &str| fs::write(&source, format!("def leaf(): pass\ndef {name}(): leaf()")).unwrap();
    edit("first");
    f.index();
    let query = || {
        let mut cmd = f.cmd(env!("CARGO_BIN_EXE_codegraph"));
        cmd.args([
            "callers",
            &format!("{path}:1:5"),
            "--config",
            "config.toml",
            "--depth",
            "1",
            "--json",
            "--timings",
        ]);
        if warm {
            cmd.args(["--no-index", "--idle", "3"]);
        } else {
            cmd.args(["--idle", "0"]);
        }
        let out = cmd.output().unwrap();
        assert!(out.status.success(), "{out:?}");
        let data: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        (
            data["rows"][0]["symbol"].clone(),
            String::from_utf8(out.stderr).unwrap(),
        )
    };
    assert_eq!(query().0, "first");
    let (_, log) = query();
    assert!(
        log.contains(if warm {
            "server=reused"
        } else {
            "cached_trees=1"
        }),
        "{log}"
    );
    edit("second");
    assert_eq!(query().0, "second");
}

#[test]
fn hidden_position_refreshes_saved_tree() {
    excluded_position_after_edit(".hidden.py", false)
}

#[test]
fn excluded_position_refreshes_warm_server() {
    excluded_position_after_edit("build/sample.py", true)
}

#[test]
fn background_publication_holds_one_lease_after_the_client_exits() {
    let f = Fixture::new();
    let file = f.root.join("main.rs");
    fs::write(&file, "fn hello(){}").unwrap();
    f.index();
    let cache = f.cache().unwrap();
    let dir = cache.parent().unwrap();
    let writer = fs::File::open(dir).unwrap();
    writer.lock().unwrap();
    let lease = fs::File::create(dir.join("automatic.lock")).unwrap();
    fs::write(file, "fn changed(){}").unwrap();
    f.query("missing", false);
    // The CLI has exited. The background process still waits for the writer.
    assert!(matches!(
        lease.try_lock(),
        Err(fs::TryLockError::WouldBlock)
    ));
    f.query("missing", false);
    writer.unlock().unwrap();
    let until = Instant::now() + Duration::from_secs(5);
    while let Err(fs::TryLockError::WouldBlock) = lease.try_lock() {
        assert!(Instant::now() < until, "background lease was not released");
        std::thread::yield_now();
    }
    assert!(f.index().contains("updated=0"));
}
