//! Watcher lifecycle with a deterministic Native child, no SDK installation.
#![cfg(any(feature = "dart", feature = "dart-native"))]

use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::Path,
    process::Command,
    time::{Duration, Instant},
};

fn wait_until(mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !done() {
        assert!(
            Instant::now() < deadline,
            "watcher did not publish the update"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

struct Watch<'a>(&'a Path);

impl Watch<'_> {
    fn run(&self, args: &[&str]) -> std::io::Result<std::process::Output> {
        Command::new(env!("CARGO_BIN_EXE_codegraph"))
            .current_dir(self.0.join("project"))
            .env("HOME", self.0)
            .env("TMPDIR", self.0)
            .env("DART_SDK", self.0.join("sdk"))
            .env("CODEGRAPH_NATIVE_DART", self.0.join("worker"))
            .args(args)
            .args(["--lang", "dart", "--config"])
            .arg(self.0.join("config.toml"))
            .output()
    }
}

impl Drop for Watch<'_> {
    fn drop(&mut self) {
        let stopped = self.run(&["stop", "--all"]);
        if !std::thread::panicking() {
            let output = stopped.unwrap();
            assert!(output.status.success(), "{output:?}");
        }
    }
}

#[test]
fn dart_watcher_reuses_restarts_and_recovers_without_leaking_requests() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().canonicalize().unwrap();
    let root = home.join("project");
    fs::create_dir_all(root.join(".codegraph")).unwrap();
    fs::set_permissions(root.join(".codegraph"), fs::Permissions::from_mode(0o700)).unwrap();
    fs::create_dir_all(home.join("sdk/lib/core")).unwrap();
    fs::write(home.join("sdk/lib/core/core.dart"), "").unwrap();
    let source = root.join("main.dart");
    fs::write(&source, "void main() {}\n").unwrap();
    let config = home.join("config.toml");
    let native = "[dart]\nmode='native'\n";
    fs::write(&config, native).unwrap();
    fs::set_permissions(&config, fs::Permissions::from_mode(0o600)).unwrap();
    let worker = home.join("worker");
    fs::write(&worker, r#"#!/bin/sh
set -eu
reply() {
    echo "$1 $$" >> "$HOME/runs"
    echo '{"version":3,"language":"dart","workspaces":[{"files":["main.dart"],"partial":false,"definitions":[{"at":[0,1,6],"name":"main","owner":"","end":1,"test":false}],"sites":[]}]}'
}
if [ "$1" = --graph ]; then
    cat >/dev/null
    reply once
    exit
fi
test "$1" = --watch
while read -r line; do
    test "$line" = '["main.dart"]'
    if test -f "$HOME/crash"; then exit 1; fi
    reply watch
done
"#).unwrap();
    fs::set_permissions(&worker, fs::Permissions::from_mode(0o700)).unwrap();
    let watcher = Watch(&home);
    let output = watcher.run(&["start", "--idle", "60"]).unwrap();
    assert!(output.status.success(), "{output:?}");
    let state = root.join(".codegraph/cache/session-state");
    let revision = || {
        let info: serde_json::Value = serde_json::from_slice(&fs::read(&state).unwrap()).unwrap();
        assert_eq!(info["failed"], false);
        assert_eq!(info["partial"], false);
        info["revision"].as_u64().unwrap()
    };
    let edit = |n| {
        let previous = revision();
        fs::write(&source, format!("void main() {{}} // edit {n}\n")).unwrap();
        wait_until(|| revision() > previous);
    };
    let runs = || fs::read_to_string(home.join("runs")).unwrap();
    let initial = runs();
    assert!(initial.starts_with("watch "));
    edit(1);
    assert_eq!(runs(), initial.repeat(2));
    fs::write(home.join("sdk/version"), "updated").unwrap();
    edit(2);
    let restarted = runs();
    assert!(restarted.lines().last().unwrap().starts_with("watch "));
    assert_ne!(restarted.lines().last(), initial.lines().last());
    let log = root.join(".codegraph/logs/errors.jsonl");
    fs::write(home.join("crash"), "").unwrap();
    edit(3);
    assert!(runs().lines().last().unwrap().starts_with("once "));
    assert!(!log.exists());
    fs::write(&config, format!("{native}[logging]\nenabled=true\n")).unwrap();
    edit(4);
    assert!(runs().lines().last().unwrap().starts_with("once "));
    let events = fs::read_to_string(log).unwrap();
    assert!(events.contains("native_session"));
    assert!(!events.contains("main.dart") && !events.contains(home.to_str().unwrap()));
    fs::remove_file(home.join("crash")).unwrap();
    edit(5);
    assert!(runs().lines().last().unwrap().starts_with("watch "));
    drop(watcher);
    wait_until(|| !state.exists());
}

fn review_project(home: &Path) -> Watch<'_> {
    let root = home.join("project");
    fs::create_dir_all(root.join(".codegraph")).unwrap();
    fs::set_permissions(root.join(".codegraph"), fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(root.join("main.dart"), "void main() {}").unwrap();
    fs::write(home.join("config.toml"), "[dart]\nmode='native'\n").unwrap();
    fs::set_permissions(home.join("config.toml"), fs::Permissions::from_mode(0o600)).unwrap();
    for sdk in ["sdk", "other"] {
        fs::create_dir_all(home.join(sdk).join("lib/core")).unwrap();
        fs::write(home.join(sdk).join("lib/core/core.dart"), "").unwrap();
    }
    fs::write(home.join("worker"),r#"#!/bin/sh
reply() {
  echo '{"version":3,"language":"dart","workspaces":[{"files":["main.dart"],"partial":false,"partial_files":[0],"definitions":[{"at":[0,1,6],"name":"main","owner":"","end":1,"test":false}],"sites":[]}]}'
}
if test "$1" = --graph; then cat >/dev/null; reply; exit; fi
while read -r line; do reply; done
"#).unwrap();
    fs::set_permissions(home.join("worker"), fs::Permissions::from_mode(0o700)).unwrap();
    Watch(home)
}

#[test]
fn review_regression_dart_worker_rejects_mismatched_sdk() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().canonicalize().unwrap();
    let w = review_project(&home);
    let first = w.run(&["start", "--idle", "60"]).unwrap();
    assert!(first.status.success(), "{first:?}");
    let next = Command::new(env!("CARGO_BIN_EXE_codegraph"))
        .current_dir(home.join("project"))
        .env("HOME", &home)
        .env("TMPDIR", &home)
        .env("CODEGRAPH_NATIVE_DART", home.join("worker"))
        .env("DART_SDK", home.join("other"))
        .args(["start", "--idle", "60", "--lang", "dart", "--config"])
        .arg(home.join("config.toml"))
        .output()
        .unwrap();
    assert!(
        !next.status.success()
            && String::from_utf8_lossy(&next.stderr).contains("different project environment"),
        "{next:?}"
    );
}

#[test]
fn review_regression_dart_partial_is_not_a_limit() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().canonicalize().unwrap();
    let w = review_project(&home);
    let out = w.run(&["index"]).unwrap();
    assert!(out.status.success(), "{out:?}");
    let out = w.run(&["relations", "--json"]).unwrap();
    let result = String::from_utf8(out.stdout).unwrap();
    assert!(
        result.contains("incomplete") && !result.contains("limit reached"),
        "{result}"
    );
}

#[test]
fn review_regression_dart_index_renews_matching_idle_client() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().canonicalize().unwrap();
    let _watch = review_project(&home);
    // Detach from the test runner's controlling terminal to obtain an idle lease.
    let first = Command::new("python3")
        .args([
            "-c",
            "import os,sys; os.setsid(); os.execv(sys.argv[1],sys.argv[1:])",
            env!("CARGO_BIN_EXE_codegraph"),
        ])
        .current_dir(home.join("project"))
        .env("HOME", &home)
        .env("TMPDIR", &home)
        .env("CODEGRAPH_NATIVE_DART", home.join("worker"))
        .env("DART_SDK", home.join("sdk"))
        .args(["start", "--idle", "60", "--lang", "dart", "--config"])
        .arg(home.join("config.toml"))
        .output()
        .unwrap();
    assert!(first.status.success(), "{first:?}");
    let dir = home.join("project/.codegraph/cache");
    let client = fs::read_dir(&dir)
        .unwrap()
        .flatten()
        .find(|e| e.file_name().to_string_lossy().starts_with("client-idle-"))
        .unwrap()
        .path();
    let revision = || {
        serde_json::from_slice::<serde_json::Value>(&fs::read(dir.join("session-state")).unwrap())
            .unwrap()["revision"]
            .as_u64()
            .unwrap()
    };
    let previous = revision();
    let old = std::time::SystemTime::now() - Duration::from_secs(25);
    fs::File::options()
        .write(true)
        .open(&client)
        .unwrap()
        .set_modified(old)
        .unwrap();
    fs::write(home.join("project/main.dart"), "void main() { unknown(); }").unwrap();
    wait_until(|| revision() > previous);
    assert!(client.metadata().unwrap().modified().unwrap() > old + Duration::from_secs(1));
}
