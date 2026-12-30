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
