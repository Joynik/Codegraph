//! Cross-module regressions for discovery, analysis, and query reporting.
#![cfg(all(
    feature = "rust",
    feature = "python",
    feature = "typescript",
    feature = "swift"
))]
use serde_json::{Value, json};
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    process::{Command, Output},
};

struct Project(tempfile::TempDir);
impl Project {
    fn new() -> Self {
        let p = Self(tempfile::tempdir().unwrap());
        fs::create_dir(p.root()).unwrap();
        p
    }
    fn root(&self) -> std::path::PathBuf {
        self.0.path().join("src")
    }
    fn write(&self, path: &str, content: &str) {
        let file = self.root().join(path);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        if path.starts_with(".codegraph/") {
            fs::set_permissions(file.parent().unwrap(), fs::Permissions::from_mode(0o700)).unwrap();
        }
        fs::write(&file, content).unwrap();
        if path.starts_with(".codegraph/") {
            fs::set_permissions(file, fs::Permissions::from_mode(0o600)).unwrap();
        }
    }
    fn run(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_codegraph"))
            .current_dir(self.root())
            .env("HOME", self.0.path())
            .env("TMPDIR", self.0.path())
            .env("CODEGRAPH_NATIVE_PYTHON", self.0.path().join("worker"))
            .env("CODEGRAPH_MAX_FILE_MIB", "1")
            .args(args)
            .output()
            .unwrap()
    }
    fn text(&self, args: &[&str]) -> String {
        let out = self.run(args);
        assert!(matches!(out.status.code(), Some(0 | 2)), "{out:?}");
        String::from_utf8(out.stdout).unwrap()
    }
    fn json(&self, args: &[&str]) -> Value {
        let out = self.run(&[args, &["--json"]].concat());
        serde_json::from_slice(&out.stdout).unwrap_or_else(|_| panic!("{out:?}"))
    }
    fn native() -> Self {
        let p = Self::new();
        p.write(".codegraph/config.toml", "[python]\nmode='native'\n");
        p.write(
            "demo.py",
            "def a(): pass\ndef b(): pass\ndef f(flag):\n    pick = a if flag else b\n    pick()\n",
        );
        let defs:Vec<_>=["a","b","f"].iter().enumerate().map(|(i,n)| {
            json!({"name":n,"at":[0,i+1,5],"end":if i==2 {5}else{i+1},"owner":"","test":false})
        }).collect();
        let doc = json!({"version":3,"language":"python","workspaces":[{
            "files":["demo.py"],"definitions":defs,"partial":false,
            "conditional":[[0,5,5]],"sites":[[[0,3,5],[0,5,5],[0,1,5]],[[0,3,5],[0,5,5],[0,2,5]]]
        }]});
        let worker = p.0.path().join("worker");
        fs::write(
            &worker,
            format!("#!/bin/sh\ncat > \"$HOME/request\"\necho '{doc}'\n"),
        )
        .unwrap();
        fs::set_permissions(worker, fs::Permissions::from_mode(0o700)).unwrap();
        p
    }
}
#[test]
fn cold_definition_respects_exclusions() {
    let p = Project::new();
    p.write(
        ".codegraph/config.toml",
        "[exclude]\npaths=['ignored.py']\n",
    );
    p.write("ignored.py", "def secret(): pass\n");
    p.write("visible.py", "def public(): pass\n");
    let out = p.json(&["def", "secret"]);
    assert!(!out.to_string().contains("ignored.py"), "{out}");
    assert_eq!(p.json(&["def", "public"])["status"], "found", "{out}");
}
#[test]
fn stale_native_never_mixes_revisions() {
    let p = Project::native();
    let idx = p.run(&["index"]);
    assert!(idx.status.success(), "{idx:?}");
    assert!(p.text(&["impact", "a"]).contains("demo.py:5"));
    p.write(
        "demo.py",
        "def renamed(): pass\ndef b(): pass\ndef f(): return b()\n",
    );
    let out = p.json(&["impact", "a"]);
    assert_ne!(out["status"], "found", "{out}");
    assert!(!out.to_string().contains("demo.py:5"), "{out}");
    let current = p.json(&["impact", "b"]);
    assert_eq!(current["status"], "partial");
    assert!(current.to_string().contains("demo.py:3:17"), "{current}");
    assert!(current["errors"].to_string().contains("stale"));
}
#[test]
fn native_position_preserves_both_conditional_targets() {
    let p = Project::native();
    let idx = p.run(&["index"]);
    assert!(idx.status.success(), "{idx:?}");
    for mode in ["def", "refs"] {
        let out = p.json(&[mode, "demo.py:5:5"]);
        let s = out.to_string();
        assert!(
            s.contains("demo.py:1:5") && s.contains("demo.py:2:5") && s.contains("ambiguous"),
            "{out}"
        );
    }
}
#[test]
fn native_budget_precedes_worker_request() {
    let p = Project::native();
    p.write("large.py", &"x".repeat(1_100_000));
    let idx = p.run(&["index"]);
    assert!(idx.status.success(), "{idx:?}");
    let request = fs::read_to_string(p.0.path().join("request")).unwrap();
    assert!(
        request.contains("demo.py") && !request.contains("large.py"),
        "{request}"
    );
    let out = p.json(&["index", "--status"]);
    assert_eq!(out["languages"]["python"]["state"], "partial", "{out}");
}
#[test]
fn skipped_files_make_events_and_queries_partial() {
    let p = Project::new();
    p.write("bad.py", "\0");
    p.write("good.py", "def target(): pass\ndef foo(): target()\n");
    let events = p.text(&["index", "--events"]);
    let out = p.json(&["callers", "target"]);
    assert!(
        events.contains("index.partial") && out["status"] == "partial",
        "{events} {out}"
    );
    assert_eq!(
        p.json(&["index", "--status"])["languages"]["python"]["skipped"],
        1
    );
}
#[test]
fn unrelated_methods_do_not_shadow_imports() {
    for (ext, lib, app) in [
        (
            "py",
            "def work(): pass\n",
            "from lib import work\nclass Other:\n    def work(self): pass\ndef entry(): work()\n",
        ),
        (
            "ts",
            "export function work(){}",
            "import {work} from './lib'; class Other {work(){}} function entry(){work()}",
        ),
    ] {
        let p = Project::new();
        p.write(&format!("lib.{ext}"), lib);
        p.write(&format!("app.{ext}"), app);
        let out = p.json(&["callees", "entry"]);
        assert!(
            out["rows"]
                .as_array()
                .unwrap()
                .iter()
                .any(|v| v["symbol"] == "work"),
            "{ext} {out}"
        );
    }
}
#[test]
fn python_test_name_does_not_truncate_rust_impact() {
    let p = Project::new();
    p.write(
        "test_runner.rs",
        "fn foo(){}\nfn bar(){foo()}\nfn baz(){bar()}\n",
    );
    let out = p.json(&["impact", "test_runner.rs:1:4", "--lang", "rust"]);
    assert!(out.to_string().contains("baz"), "{out}");
}
#[test]
fn var_shadow_stops_at_enclosing_function() {
    let p = Project::new();
    p.write("src-tauri/src/main.rs","#[tauri::command]\nfn load_data(){}\nfn main(){app.invoke_handler(tauri::generate_handler![load_data]);}");
    p.write("app.js","import {invoke} from '@tauri-apps/api/core';\nfunction local(){if(true){var invoke=console.log;} invoke('load_data');}\nfunction outer(){function inner(){var invoke=console.log;} invoke('load_data');}\nfunction sibling(){if(true){let invoke=console.log;} invoke('load_data');}");
    let out = p.json(&["ipc"]);
    let rows = out["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 2, "{out}");
    assert!(rows.iter().all(|r| r["symbol"] != "local"));
}
#[test]
fn effects_are_fair_in_either_order() {
    let p = Project::new();
    let write = "std::fs::write(\"x\",\"a\");\n";
    p.write(
        "lib.rs",
        &format!(
            "fn alpha(){{\n{}}}\nfn beta(){{\n{write}}}\nfn top(){{alpha();beta()}}",
            write.repeat(6)
        ),
    );
    for (a, b) in [("alpha", "beta"), ("beta", "alpha")] {
        let out = p.json(&["impact", a, b, "--effects", "--max-results", "6"]);
        for mode in ["--agent", "--no-agent"] {
            let answer = p.text(&["impact", a, b, "--effects", "--max-results", "6", mode]);
            assert!(
                answer
                    .lines()
                    .any(|l| l.contains("write") && l.contains("beta")),
                "{mode} {answer}"
            );
        }
        for target in [a, b] {
            assert!(
                out["rows"].as_array().unwrap().iter().any(
                    |r| r["target"] == target && r["kind"].as_str().unwrap().contains("effect")
                ),
                "{out}"
            );
        }
    }
}
#[test]
fn context_keeps_call_before_large_neighbor() {
    let p = Project::new();
    p.write(
        "lib.rs",
        &format!(
            "fn foo() {{}}\n// {}\nfn bar() {{foo()}}\n",
            "1".repeat(510)
        ),
    );
    for n in ["175", "170", "180"] {
        let out = p.text(&["callers", "foo", "--context", "1", "--max-tokens", n]);
        assert!(out.contains("fn bar()"), "{n} {out}");
    }
}
#[test]
fn swift_output_is_not_a_compilation_input() {
    let p = Project::new();
    p.write("main.swift", "func main(){}");
    p.write("out.swift", "func old(){}");
    p.write("build.sh", "swiftc main.swift -o out.swift\n");
    let out = p.json(&["relations", "compiles"]);
    assert_eq!(out["rows"].as_array().unwrap().len(), 1, "{out}");
}

#[test]
fn explain_displays_native_candidates_in_all_formats() {
    let p = Project::native();
    assert!(p.run(&["index"]).status.success());
    let out = p.json(&["explain", "demo.py:5:5"]);
    assert_eq!(out["rows"].as_array().unwrap().len(), 2, "{out}");
    for flag in ["--agent", "--no-agent", "--compact"] {
        let text = p.text(&["explain", "demo.py:5:5", flag]);
        assert!(
            text.contains("native")
                && text.contains("conditional")
                && text.contains("1:5")
                && text.contains("2:5"),
            "{text}"
        );
    }
}
#[test]
fn explain_distinguishes_rejected_names_and_unknown_call() {
    let p = Project::new();
    p.write("lib.rs", "fn leaf(){}\nfn run(){leaf();unknown()}\n");
    p.write("other.rs", "fn leaf(){}\n");
    let result = p.json(&["explain", "lib.rs:2:10"]);
    assert_eq!(result["rows"][0]["site"], "lib.rs:1:4", "{result}");
    assert_eq!(result["rows"][1]["kind"], "rejected", "{result}");
    let context = p.json(&["explain", "lib.rs:2:10", "--context", "1"]);
    assert_eq!(
        context["context"]["lib.rs"]["1"], "fn leaf(){}",
        "{context}"
    );
    let unknown = p.json(&["explain", "lib.rs:2:17"]);
    assert_eq!(unknown["rows"][0]["kind"], "unresolved", "{unknown}");
}
#[test]
fn reasons_explain_skips_and_changed_inputs_without_refresh() {
    let p = Project::new();
    p.write("a.py", "def a(): pass\n");
    p.write("large.py", &"x".repeat(1_100_000));
    assert!(p.run(&["index"]).status.success());
    let out = p.json(&["index", "--status", "--why"]);
    assert_eq!(out["reasons"][0]["file"], "large.py", "{out}");
    assert_eq!(out["reasons"][0]["bytes"], 1_100_000);
    assert_eq!(out["reasons"][0]["limit"], 1 << 20);
    p.write("a.py", "def updated(): pass\n");
    for _ in 0..2 {
        let text = p.text(&["index", "--status", "--why"]);
        assert!(
            text.contains("stale") && text.contains("a.py") && text.contains("changed"),
            "{text}"
        );
    }
    assert!(!p.run(&["index", "--why"]).status.success());
}

#[test]
fn since_compares_worktree_and_deleted_symbols_with_base_tests() {
    let p = Project::new();
    let git = |argv: &[&str]| {
        let o = Command::new("git")
            .current_dir(p.root())
            .env("HOME", p.0.path())
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .args([
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.invalid",
                "-c",
                "core.hooksPath=/dev/null",
            ])
            .args(argv)
            .output()
            .unwrap();
        assert!(o.status.success(), "{o:?}");
        o.stdout
    };
    git(&["init", "-q"]);
    p.write(
        "lib.rs",
        "fn gone(){}\nfn caller(){gone()}\nfn changed(){let n=1;}\n#[test]\nfn check(){caller()}\n",
    );
    p.write("ignored.py", "def excluded(): pass\n");
    git(&["add", "lib.rs", "ignored.py"]);
    git(&["commit", "-qm", "base"]);
    p.write(
        ".codegraph/config.toml",
        "[exclude]\npaths=['ignored.py']\n",
    );
    let unchanged = p.json(&["impact", "--since", "HEAD"]);
    assert_eq!(unchanged["status"], "none", "{unchanged}");
    p.write(
        "lib.rs",
        "fn caller(){gone()}\nfn changed(){let n=2;}\n#[test]\nfn check(){caller()}\n",
    );
    p.write("new.rs", "fn fresh(){}\n");
    p.write("ignored.py", "def hidden(): pass\n");
    let before = git(&["status", "--porcelain"]);
    let out = p.json(&["impact", "--since", "HEAD"]);
    let rows = out["rows"].as_array().unwrap();
    for (name, kind) in [
        ("gone", "deleted"),
        ("fresh", "added"),
        ("changed", "modified"),
    ] {
        assert!(
            rows.iter()
                .any(|r| r["kind"] == kind && r["symbol"] == name),
            "{out}"
        );
    }
    assert!(
        rows.iter()
            .any(|r| r["symbol"] == "caller" && r["site"].as_str().unwrap().contains("lib.rs:2:")),
        "{out}"
    );
    assert!(
        rows.iter()
            .any(|r| r["symbol"] == "check" && r["kind"] == "test"),
        "{out}"
    );
    assert!(!out.to_string().contains("ignored.py"));
    for mode in ["--agent", "--no-agent"] {
        let text = p.text(&["impact", "--since", "HEAD", mode]);
        assert!(
            text.contains("gone")
                && text.contains("check")
                && text.contains("base")
                && text.contains("fresh"),
            "{text}"
        );
    }
    assert!(!p.run(&["impact", "--since", "bad-ref"]).status.success());
    let limited = p.json(&["impact", "--since", "HEAD", "--max-results", "3"]);
    for kind in ["modified", "added", "deleted"] {
        assert!(
            limited["rows"]
                .as_array()
                .unwrap()
                .iter()
                .any(|r| r["kind"] == kind),
            "{limited}"
        );
    }
    assert_eq!(git(&["status", "--porcelain"]), before);
}

#[test]
fn diagnostics_respect_logging_and_do_not_disclose_arguments() {
    let p = Project::new();
    p.write("lib.rs", "fn sample(){}\n");
    let log = p.root().join(".codegraph/logs/errors.jsonl");
    for enabled in [false, true] {
        p.write(
            ".codegraph/config.toml",
            &format!("[logging]\nenabled={enabled}\n"),
        );
        for args in [
            vec!["impact", "--since", "private-revision"],
            vec!["explain", "private-path.rs:1:2"],
        ] {
            assert!(!p.run(&args).status.success());
        }
        assert_eq!(log.exists(), enabled);
    }
    let events = fs::read_to_string(log).unwrap();
    assert!(
        events.contains("impact") && events.contains("explain"),
        "{events}"
    );
    assert!(!events.contains("private-") && !events.contains(p.root().to_str().unwrap()));
}

#[test]
fn large_call_trees_keep_unique_sites_and_cg_explains_positions() {
    let p = Project::new();
    let callers = (0..96)
        .map(|n| format!("fn user_{n}(){{leaf()}}\n"))
        .collect::<String>();
    p.write("lib.rs", &format!("fn leaf(){{}}\n{callers}"));
    let out = p.json(&["callers", "leaf", "--max-results", "100"]);
    assert_eq!(out["rows"].as_array().unwrap().len(), 96);
    assert_eq!(out["status"], "found");
    let cfg = ["explain", "lib.rs:2:13"];
    let short = Command::new(env!("CARGO_BIN_EXE_cg"))
        .current_dir(p.root())
        .env("HOME", p.0.path())
        .env("TMPDIR", p.0.path())
        .args(cfg)
        .output()
        .unwrap();
    assert_eq!(
        short.stdout,
        p.run(&[cfg.as_slice(), &["--compact", "--max-tokens", "2000"]].concat())
            .stdout
    );
    assert!(short.status.success(), "{short:?}");
}

#[test]
fn watcher_reuses_native_graph_and_respects_one_shot_mode() {
    let p = Project::native();
    let args = ["callees", "demo.py:3:5", "--timings", "--json"];
    let start = p.run(&["start", "--lang", "python", "--idle", "60"]);
    assert!(start.status.success(), "{start:?}");
    let cold = p.run(&args);
    let warm = p.run(&args);
    let once = p.run(&[&args[..], &["--idle", "0"]].concat());
    let stop = p.run(&["stop", "--all"]);
    assert!(stop.status.success(), "{stop:?}");
    assert!(
        String::from_utf8_lossy(&cold.stderr).contains("graph_cache=loaded"),
        "{cold:?}"
    );
    assert!(
        String::from_utf8_lossy(&warm.stderr).contains("graph_cache=reused"),
        "{warm:?}"
    );
    assert!(!String::from_utf8_lossy(&once.stderr).contains("graph_cache="));
    assert!(String::from_utf8_lossy(&warm.stdout).contains("nativegraph"));
    assert_eq!(cold.stdout, warm.stdout);
    assert_eq!(warm.stdout, once.stdout);
}

#[test]
fn cached_position_tracks_republished_sources() {
    let p = Project::new();
    p.write(".codegraph/config.toml", "[python]\nmode='syntax'\n");
    let args = ["callers", "mod.py:1:5", "--timings", "--json"];
    p.write("mod.py", "def leaf(): pass\ndef before(): leaf()\n");
    let start = p.run(&["start", "--lang", "python", "--idle", "60"]);
    assert!(start.status.success(), "{start:?}");
    let first = p.run(&args);
    p.write("mod.py", "def leaf(): pass\ndef after(): leaf()\n");
    let index = p.run(&["index"]);
    let second = p.run(&args);
    let stop = p.run(&["stop", "--all"]);
    assert!(stop.status.success(), "{stop:?}");
    assert!(index.status.success(), "{index:?}");
    assert!(
        String::from_utf8_lossy(&first.stdout).contains("before"),
        "{first:?}"
    );
    let text = String::from_utf8_lossy(&second.stdout);
    assert!(
        text.contains("after") && !text.contains("before"),
        "{second:?}"
    );
    assert!(
        String::from_utf8_lossy(&second.stderr).contains("graph_cache=loaded"),
        "{second:?}"
    );
}

#[test]
fn snapshot_keeps_parent_and_nested_ignore_rules_across_branches() {
    let p = Project::new();
    p.write("pkg/.gitignore", "private.py\n");
    for i in 0..16 {
        let dir = format!("pkg/mod{i}");
        p.write(&format!("{dir}/private.py"), "def private(): pass\n");
        p.write(&format!("{dir}/public.py"), "def visible(): pass\n");
        p.write(&format!("{dir}/.gitignore"), "local.py\n");
        p.write(&format!("{dir}/local.py"), "def hidden(): pass\n");
    }
    p.write("pkg/mod5/.gitignore", "!private.py\nlocal.py\n");
    p.write("pkg/mod6/pyvenv.cfg", "");
    let index = p.text(&["index", "--syntax-only"]);
    assert!(index.contains("updated=16"), "{index}");
    assert!(p.text(&["index", "--syntax-only"]).contains("updated=0"));
    p.write("pkg/mod3/.gitignore", "");
    p.write("pkg/mod9/new.py", "def added(): pass\n");
    let next = p.text(&["index", "--syntax-only"]);
    assert!(next.contains("updated=2"), "{next}");
}

#[test]
fn review_regression_static_refs_count_every_omitted_site() {
    let project = Project::new();
    project.write(
        "calls.py",
        "def target(): pass\ndef caller():\n    target()\n    target()\n    target()\n    target()\n    target()\n",
    );
    let report = project.json(&["refs", "target", "--max-results", "1"]);
    assert_eq!(report["rows"].as_array().unwrap().len(), 1);
    assert_eq!(report["omitted"], 4);
}
