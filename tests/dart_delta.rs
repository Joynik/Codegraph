//! Verify Dart Native persistence across edits and idle worker eviction.
#![cfg(any(feature = "dart", feature = "dart-native"))]
use serde_json::json;
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::Path,
    process::Command,
    time::{Duration, Instant},
};

fn fixture(home: &Path, script: &str, settings: &str) {
    let root = home.join("app");
    let sdk = home.join("sdk");
    fs::create_dir_all(sdk.join("lib/core")).unwrap();
    fs::write(sdk.join("lib/core/core.dart"), "").unwrap();
    let state = root.join(".codegraph");
    fs::create_dir_all(&state).unwrap();
    fs::set_permissions(&state, fs::Permissions::from_mode(0o700)).unwrap();
    let worker = home.join("worker");
    fs::write(&worker, script).unwrap();
    fs::set_permissions(&worker, fs::Permissions::from_mode(0o700)).unwrap();
    let config = home.join("settings.toml");
    fs::write(&config, settings).unwrap();
    fs::set_permissions(&config, fs::Permissions::from_mode(0o600)).unwrap();
}

fn command(home: &Path, args: &[&str]) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_codegraph"));
    cmd.current_dir(home.join("app"))
        .env("HOME", home)
        .env("TMPDIR", home)
        .env("DART_SDK", home.join("sdk"))
        .env("CODEGRAPH_NATIVE_DART", home.join("worker"))
        .args(args)
        .args(["--lang", "dart", "--config"])
        .arg(home.join("settings.toml"));
    cmd
}

fn run(home: &Path, args: &[&str]) -> String {
    let out = command(home, args).output().unwrap();
    assert!(out.status.success(), "{out:?}");
    String::from_utf8(out.stdout).unwrap()
}

#[test]
fn dart_overlay_replaces_unedited_callers_and_compacts_on_inventory_change() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().canonicalize().unwrap();
    let root = home.join("app");
    let state = root.join(".codegraph");
    fixture(
        &home,
        "#!/bin/sh\nset -eu\ntest \"$1\" = --graph\ncat >/dev/null\ncat \"$HOME/graph.json\"\n",
        "[dart]\nmode='native'\n",
    );
    fs::write(
        root.join("a.dart"),
        "import 'b.dart';\nvoid caller(){ target(); }\n",
    )
    .unwrap();
    let source = root.join("b.dart");
    let publish = |insert: bool, add: bool| {
        let mut files = vec!["a.dart", "b.dart"];
        let mut defs = vec![json!({"at":[0,2,6],"name":"caller","owner":"","end":2,"test":false})];
        if insert {
            defs.push(json!({"at":[1,1,6],"name":"other","owner":"","end":1,"test":false}));
        }
        let line = if insert { 2 } else { 1 };
        defs.push(json!({"at":[1,line,6],"name":"target","owner":"","end":line,"test":false}));
        fs::write(
            &source,
            if insert {
                "void other(){}\nvoid target(){}\n"
            } else {
                "void target(){}\n"
            },
        )
        .unwrap();
        if add {
            fs::write(root.join("c.dart"), "// new file\n").unwrap();
            files.push("c.dart");
        }
        let graph = json!({"language":"dart","version":3,"workspaces":[{
            "files":files,"definitions":defs,"sites":[[[0,2,6],[0,2,16],[1,line,6]]],"partial":false
        }]});
        fs::write(home.join("graph.json"), graph.to_string()).unwrap();
        run(&home, &["index"]);
        let output = run(&home, &["callees", "caller", "--json"]);
        let result: serde_json::Value = serde_json::from_str(&output).unwrap();
        let row = &result["rows"][0];
        assert_eq!(row["symbol"], "target", "{output}");
        assert!(
            row["kind"].as_str().unwrap().contains("nativegraph"),
            "{output}"
        );
    };
    publish(false, false);
    let dir = fs::read_dir(state.join("cache"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .find(|dir| dir.join("sources").is_file())
        .unwrap();
    let base = fs::read(dir.join("sources")).unwrap();
    publish(true, false);
    assert_eq!(base, fs::read(dir.join("sources")).unwrap());
    let overlay = fs::read(dir.join("changes")).unwrap();
    let records: serde_json::Value = serde_json::from_slice(&overlay[8..]).unwrap();
    for path in ["a.dart", "b.dart"] {
        assert!(records["changes"][path].is_object());
    }
    publish(false, false);
    assert_eq!(base, fs::read(dir.join("sources")).unwrap());
    publish(false, true);
    assert!(!dir.join("changes").exists());
    assert_ne!(base, fs::read(dir.join("sources")).unwrap());
}

#[test]
fn idle_dart_worker_exits_and_next_edit_starts_with_a_full_selection() {
    struct Stop<'a>(&'a Path);
    impl Drop for Stop<'_> {
        fn drop(&mut self) {
            let result = command(self.0, &["stop", "--all"]).output();
            if !std::thread::panicking() {
                assert!(result.unwrap().status.success());
            }
        }
    }
    fn wait_for(mut check: impl FnMut() -> bool) {
        let start = Instant::now();
        while !check() {
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "worker did not reach expected state"
            );
            std::thread::sleep(Duration::from_millis(25));
        }
    }
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().canonicalize().unwrap();
    fixture(
        &home,
        r#"#!/bin/sh
set -eu
test "$1" = --watch
test "$CODEGRAPH_DART_DELTAS" = 1
test "$CODEGRAPH_DART_CONTEXT_IDLE_MS" = 500
while read -r line; do
    test "$line" = '["main.dart"]'
    echo "$$" >> "$HOME/pids"
    echo '{"version":3,"revision":1,"language":"dart","workspaces":[{"files":["main.dart"],"partial":false,"definitions":[{"at":[0,1,6],"name":"main","owner":"","end":1,"test":false}],"sites":[]}]}'
done
"#,
        "[dart]\nmode='native'\nidle_timeout=1\n",
    );
    let source = home.join("app/main.dart");
    fs::write(&source, "void main() {}\n").unwrap();
    run(&home, &["start", "--idle", "60"]);
    let _stop = Stop(&home);
    let pids = || fs::read_to_string(home.join("pids")).unwrap();
    let first = pids().trim().parse::<i32>().unwrap();
    let state = || {
        serde_json::from_slice::<serde_json::Value>(
            &fs::read(home.join("app/.codegraph/cache/session-state")).unwrap(),
        )
        .unwrap()
    };
    let before = state();
    wait_for(|| {
        // SAFETY: signal zero only probes process existence.
        let result = unsafe { libc::kill(first, 0) };
        result == -1 && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
    });
    assert_eq!(state()["revision"], before["revision"]);
    fs::write(&source, "void main() {} // wake\n").unwrap();
    wait_for(|| state()["revision"].as_u64().unwrap() > before["revision"].as_u64().unwrap());
    let after = state();
    assert_eq!(after["pid"], before["pid"]);
    assert_eq!(after["failed"], false);
    assert_eq!(after["partial"], false);
    let children = pids();
    assert_eq!(children.lines().count(), 2);
    assert_ne!(children.lines().next(), children.lines().next_back());
}
