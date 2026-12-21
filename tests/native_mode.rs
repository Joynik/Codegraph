#![cfg(any(feature = "rust-native", feature = "rust"))]
use serde_json::json;
use std::{fs, os::unix::fs::PermissionsExt, path::Path, process::Command};

fn run(root: &Path, args: &[&str]) -> String {
    let out = Command::new(env!("CARGO_BIN_EXE_codegraph"))
        .current_dir(root)
        .env("HOME", root.parent().unwrap())
        .env("TMPDIR", root.parent().unwrap())
        .env(
            "CODEGRAPH_NATIVE_RUST",
            root.parent().unwrap().join("worker"),
        )
        .args(args)
        .arg("--config")
        .arg(root.parent().unwrap().join("settings.toml"))
        .output()
        .unwrap();
    assert!(out.status.success(), "{:?}", out);
    String::from_utf8(out.stdout).unwrap()
}

#[test]
fn dynamic_refreshes_once_and_shares_native_without_polluting_syntax() {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().canonicalize().unwrap();
    let root = base.join("project");
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(
        root.join("Cargo.toml"),
        "[package]\nname='demo'\nversion='1.0.0'\n",
    )
    .unwrap();
    let source = root.join("src/lib.rs");
    let text = "fn foo(){ alias(); }\nfn actual(){}\nfn alias(){}\n";
    fs::write(&source, text).unwrap();
    let worker = base.join("worker");
    let doc = json!({"version":2,"language":"rust","workspaces":[{"files":["src/lib.rs"],"partial":false,"definitions":[
    {"at":[0,1,4],"name":"foo","owner":"","end":1,"test":false},
    {"at":[0,2,4],"name":"actual","owner":"","end":2,"test":false}],"sites":[[[0,1,4],[0,1,11],[0,2,4]]]}]});
    fs::write(
        &worker,
        format!("#!/bin/sh\n[ \"$1\" = --graph ] || exit 2\necho run >> ../runs\necho '{doc}'\n"),
    )
    .unwrap();
    fs::set_permissions(&worker, fs::Permissions::from_mode(0o700)).unwrap();
    let cfg = base.join("settings.toml");
    fs::write(
        &cfg,
        "[rust]\nmode='dynamic'\n[rust-dynamic]\nbackend='native'\n",
    )
    .unwrap();
    let query = ["callees", "foo", "--json"];
    for _ in 0..2 {
        let result = run(&root, &query);
        assert!(
            result.contains("nativegraph") && result.contains("actual"),
            "{result}"
        );
    }
    let runs = || {
        fs::read_to_string(base.join("runs"))
            .unwrap()
            .lines()
            .count()
    };
    assert_eq!(runs(), 1);
    fs::write(&source, format!("{text}// edit\n")).unwrap();
    assert!(run(&root, &query).contains("nativegraph"));
    assert_eq!(runs(), 2);
    fs::write(&cfg, "[rust]\nmode='native'\n").unwrap();
    assert!(run(&root, &query).contains("nativegraph"));
    run(&root, &["index", "--syntax-only"]);
    fs::write(&cfg, "[rust]\nmode='syntax'\n").unwrap();
    let fallback = run(&root, &query);
    assert!(fallback.contains("alias") && !fallback.contains("nativegraph"));
    fs::write(&cfg, "[rust]\nmode='native'\n").unwrap();
    assert!(run(&root, &query).contains("nativegraph"));
    assert_eq!(runs(), 2);
    fs::write(&worker, "#!/bin/sh\necho '{}'\n").unwrap();
    run(&root, &["index"]);
    let fallback = run(&root, &query);
    assert!(fallback.contains("alias") && !fallback.contains("nativegraph"));
    let log = root.join(".codegraph/logs/errors.jsonl");
    assert!(!log.exists());
    fs::write(&cfg, "[rust]\nmode='native'\n[logging]\nenabled=true\n").unwrap();
    run(&root, &["index"]);
    let record = fs::read_to_string(log).unwrap();
    assert!(record.contains("native_index") && !record.contains(base.to_str().unwrap()));
    fs::remove_file(worker).unwrap();
    let fallback = run(&root, &query);
    assert!(fallback.contains("alias") && !fallback.contains("nativegraph"));
}

#[test]
fn partial_workspace_survives_bridge_linking_even_without_functions() {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().canonicalize().unwrap();
    let root = base.join("probe");
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(
        root.join("Cargo.toml"),
        "[package]\nname='probe'\nversion='1.0.0'\n",
    )
    .unwrap();
    fs::write(root.join("src/lib.rs"), "pub struct T;\n").unwrap();
    let worker = base.join("worker");
    let doc = json!({"version":2,"language":"rust","workspaces":[{"files":["src/lib.rs"],"partial":true,"definitions":[],"sites":[]}]});
    fs::write(&worker, format!("#!/bin/sh\necho '{doc}'\n")).unwrap();
    fs::set_permissions(&worker, fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(base.join("settings.toml"), "[rust]\nmode='native'\n").unwrap();
    run(&root, &["index"]);
    let status: serde_json::Value =
        serde_json::from_str(&run(&root, &["index", "--status", "--json"])).unwrap();
    assert_eq!(status["languages"]["rust"]["partial_files"], 1);
    assert_eq!(status["languages"]["rust"]["state"], "partial");
}

#[test]
fn cached_structures_never_restore_old_call_targets_or_file_ids() {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().canonicalize().unwrap();
    let root = base.join("project");
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(
        root.join("Cargo.toml"),
        "[package]\nname='demo'\nversion='1.0.0'\n",
    )
    .unwrap();
    fs::write(base.join("settings.toml"), "[rust]\nmode='native'\n").unwrap();
    let mut files = vec!["src/lib.rs".to_string(), "src/targets.rs".to_string()];
    for i in 0..24 {
        files.push(format!("src/probe_{i}.rs"));
    }
    for path in &files {
        fs::write(root.join(path), "pub struct T;\n").unwrap();
    }
    fs::write(root.join("src/lib.rs"), "fn entry(){ alias(); }\n").unwrap();
    fs::write(root.join("src/targets.rs"), "fn one(){}\nfn two(){}\n").unwrap();
    let response = |line| {
        let mut current = files.clone();
        if root.join("src/aaa.rs").exists() {
            current.push("src/aaa.rs".to_owned());
        }
        json!({"version":2,"language":"rust","workspaces":[{"files":current,"partial":false,"definitions":[
        {"at":[0,1,4],"name":"entry","owner":"","end":1,"test":false},
        {"at":[1,1,4],"name":"one","owner":"","end":1,"test":false},
        {"at":[1,2,4],"name":"two","owner":"","end":2,"test":false}],
        "sites":[[[0,1,4],[0,1,13],[1,line,4]]]}]})
    };
    let worker = base.join("worker");
    fs::write(&worker, "#!/bin/sh\ncat ../reply\n").unwrap();
    fs::set_permissions(&worker, fs::Permissions::from_mode(0o700)).unwrap();
    let index = |line| {
        fs::write(base.join("reply"), response(line).to_string()).unwrap();
        run(&root, &["index"]);
        let result: serde_json::Value =
            serde_json::from_str(&run(&root, &["callees", "entry", "--json"])).unwrap();
        result["rows"][0]["symbol"].clone()
    };
    assert_eq!(index(1), "one");
    // A new file shifts sorted graph IDs. The unchanged caller must follow the new response.
    fs::write(root.join("src/aaa.rs"), "pub struct First;\n").unwrap();
    fs::write(root.join(&files[2]), "pub struct Changed;\n").unwrap();
    assert_eq!(index(2), "two");
    let cache = fs::read_dir(&base)
        .unwrap()
        .flatten()
        .map(|d| d.path())
        .find(|d| {
            d.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("codegraph-index-")
        })
        .unwrap();
    let structure = fs::read_dir(cache)
        .unwrap()
        .flatten()
        .map(|d| d.path().join("structure"))
        .find(|p| p.is_file())
        .unwrap();
    fs::write(&structure, "bad cache").unwrap();
    fs::write(root.join(&files[2]), "pub struct Recovered;\n").unwrap();
    assert_eq!(index(1), "one");
    assert!(structure.metadata().unwrap().len() > 16);
}

#[test]
fn peer_targets_are_order_independent_and_fetch_rechecks_the_snapshot() {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().canonicalize().unwrap();
    let root = base.join("demo");
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(
        root.join("Cargo.toml"),
        "[package]\nname='demo'\nversion='0.1.0'\n",
    )
    .unwrap();
    fs::write(root.join("src/lib.rs"), "fn entry(){ alias(); other(); }\n").unwrap();
    fs::write(root.join("src/peer.rs"), "fn one(){}\nfn two(){}\n").unwrap();
    fs::write(base.join("settings.toml"), "[rust]\nmode='native'\n").unwrap();
    let worker = base.join("worker");
    fs::write(&worker, "#!/bin/sh\ncat ../reply\n").unwrap();
    fs::set_permissions(&worker, fs::Permissions::from_mode(0o700)).unwrap();
    let write = |reverse: bool, line: usize| {
        let mut workspaces = vec![
            json!({"files":["src/lib.rs"],"partial":false,
        "definitions":[{"at":[0,1,4],"name":"entry","owner":"","end":1,"test":false}],
        "sites":[[[0,1,4],[0,1,13],null],[[0,1,4],[0,1,22],null]],
        "external":[[[0,1,13],"src/peer.rs",line,4],[[0,1,22],"src/absent.rs",1,4]]}),
            json!({"files":["src/peer.rs"],"partial":false,"definitions":[
        {"at":[0,1,4],"name":"one","owner":"","end":1,"test":false},
        {"at":[0,2,4],"name":"two","owner":"","end":2,"test":false}],"sites":[]}),
        ];
        if reverse {
            workspaces.reverse();
        }
        fs::write(
            base.join("reply"),
            json!({"version":3,"language":"rust","workspaces":workspaces}).to_string(),
        )
        .unwrap();
    };
    write(false, 1);
    run(&root, &["index"]);
    let query = || {
        let output = Command::new(env!("CARGO_BIN_EXE_codegraph"))
            .current_dir(&root)
            .env("HOME", &base)
            .env("TMPDIR", &base)
            .env("CODEGRAPH_NATIVE_RUST", &worker)
            .args(["callees", "entry", "--json", "--config"])
            .arg(base.join("settings.toml"))
            .output()
            .unwrap();
        // The missing file leaves the second call unresolved.
        assert_eq!(output.status.code(), Some(2));
        let result: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(result["rows"].as_array().unwrap().len(), 1);
        result["rows"][0]["symbol"].clone()
    };
    assert_eq!(query(), "one");
    write(true, 2);
    run(&root, &["index", "--fetch-deps"]);
    assert_eq!(query(), "two");
    let status: serde_json::Value =
        serde_json::from_str(&run(&root, &["index", "--status", "--json"])).unwrap();
    let row = &status["languages"]["rust"];
    assert_eq!(row["complete_files"], 2);
    assert_eq!(row["resolved_calls"], 1);
    assert_eq!(row["unresolved_calls"], 1);
}

#[test]
fn dependency_download_is_explicit_and_never_changes_the_project_lock() {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().canonicalize().unwrap();
    let root = base.join("demo");
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(root.join("src/lib.rs"), "pub struct T;\n").unwrap();
    fs::write(
        root.join("Cargo.toml"),
        "[package]\nname='demo'\nversion='0.1.0'\n",
    )
    .unwrap();
    fs::write(root.join("Cargo.lock"), "original").unwrap();
    fs::write(base.join("settings.toml"), "[rust]\nmode='native'\n").unwrap();
    let cargo = base.join("cargo");
    fs::write(
        &cargo,
        r#"#!/bin/sh
case "$1" in
--version) echo "cargo 1.97.0";;
metadata)
  case " $* " in *" --no-deps "*) exit 1;; esac
  echo "failed to get \`sample\` in offline mode https://private.invalid" >&2
  exit 1;;
fetch)
  [ "$CARGO_NET_OFFLINE" = false ] || exit 2
  [ "$(cat "$CARGO_RESOLVER_LOCKFILE_PATH")" = original ] || exit 3
  echo replacement > "$CARGO_RESOLVER_LOCKFILE_PATH"
  echo download >> ../actions;;
esac
"#,
    )
    .unwrap();
    let worker = base.join("worker");
    fs::write(&worker,r#"#!/bin/sh
echo '{"version":3,"language":"rust","workspaces":[{"files":["src/lib.rs"],"partial":false,"definitions":[],"sites":[]}]}'
"#).unwrap();
    for bin in [&cargo, &worker] {
        fs::set_permissions(bin, fs::Permissions::from_mode(0o700)).unwrap();
    }
    let invoke = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_codegraph"))
            .current_dir(&root)
            .env("HOME", &base)
            .env("TMPDIR", &base)
            .env("PATH", format!("{}:/usr/bin:/bin", base.display()))
            .env("CODEGRAPH_NATIVE_RUST", &worker)
            .args(args)
            .arg("--config")
            .arg(base.join("settings.toml"))
            .output()
            .unwrap()
    };
    let offline = invoke(&["index"]);
    let err = String::from_utf8_lossy(&offline.stderr);
    assert!(
        offline.status.success() && err.contains("sample") && !err.contains("private.invalid"),
        "{err}"
    );
    assert!(!base.join("actions").exists());
    assert!(
        !invoke(&["index", "--status", "--fetch-deps"])
            .status
            .success()
    );
    assert!(invoke(&["index", "--fetch-deps"]).status.success());
    assert!(invoke(&["index"]).status.success());
    assert_eq!(
        fs::read_to_string(base.join("actions")).unwrap(),
        "download\n"
    );
    assert_eq!(
        fs::read_to_string(root.join("Cargo.lock")).unwrap(),
        "original"
    );
}

#[test]
fn fetch_never_runs_an_unselected_provider() {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().canonicalize().unwrap();
    let root = base.join("demo");
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(root.join("src/lib.rs"), "fn a(){}").unwrap();
    fs::write(root.join("demo.py"), "def a(): pass").unwrap();
    fs::write(
        root.join("Cargo.toml"),
        "[package]\nname='demo'\nversion='0.1.0'\n",
    )
    .unwrap();
    fs::write(base.join("settings.toml"), "[rust]\nmode='native'\n").unwrap();
    let worker = base.join("worker");
    fs::write(&worker, "#!/bin/sh\ntouch ../invoked\nexit 1\n").unwrap();
    fs::set_permissions(&worker, fs::Permissions::from_mode(0o700)).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_codegraph"))
        .current_dir(&root)
        .env("HOME", &base)
        .env("TMPDIR", &base)
        .env("CODEGRAPH_NATIVE_RUST", worker)
        .args(["index", "--lang", "python", "--fetch-deps", "--config"])
        .arg(base.join("settings.toml"))
        .output()
        .unwrap();
    assert!(!base.join("invoked").exists());
    assert!(!out.status.success());
}

#[test]
fn nested_dependency_changes_and_limited_native_generations() {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().canonicalize().unwrap();
    let root = base.join("demo");
    fs::create_dir_all(root.join("sub/src")).unwrap();
    fs::write(root.join("sub/src/lib.rs"), "fn a(){}").unwrap();
    fs::write(
        root.join("sub/Cargo.toml"),
        "[package]\nname='demo'\nversion='0.1.0'\n",
    )
    .unwrap();
    fs::write(base.join("settings.toml"), "[rust]\nmode='native'\n").unwrap();
    let worker = base.join("worker");
    fs::write(&worker,r#"#!/bin/sh
echo run >> ../runs
echo '{"version":3,"language":"rust","workspaces":[{"files":["sub/src/lib.rs"],"definitions":[],"sites":[],"partial":false}]}'
"#).unwrap();
    fs::set_permissions(&worker, fs::Permissions::from_mode(0o700)).unwrap();
    run(&root, &["index"]);
    fs::write(root.join("sub/Cargo.lock"), "version = 4\n").unwrap();
    run(&root, &["index"]);
    let dependency_runs = fs::read_to_string(base.join("runs"))
        .unwrap()
        .lines()
        .count();
    for i in 0..5 {
        fs::write(root.join("Cargo.lock"), format!("version = 4\n# {i}")).unwrap();
        run(&root, &["index"]);
    }
    let cache = fs::read_dir(&base)
        .unwrap()
        .flatten()
        .find(|e| {
            e.file_name()
                .to_string_lossy()
                .starts_with("codegraph-index-")
        })
        .unwrap()
        .path();
    let count = fs::read_dir(cache)
        .unwrap()
        .flatten()
        .filter(|e| e.path().join("sources").is_file())
        .count();
    assert_eq!((dependency_runs, count), (2, 3));
}

fn slow_project(base: &Path, script: &str, timeout: u64) -> Command {
    let root = base.join("probe");
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(root.join("src/lib.rs"), "pub fn foo(){}").unwrap();
    fs::write(
        root.join("Cargo.toml"),
        "[package]\nname='probe'\nversion='0.1.0'\n[workspace]\n",
    )
    .unwrap();
    fs::write(
        base.join("settings.toml"),
        format!("[rust]\nmode='native'\n[rust-native]\ntimeout={timeout}\n"),
    )
    .unwrap();
    let worker = base.join("worker");
    fs::write(&worker, format!("#!/bin/sh\n{script}\n")).unwrap();
    fs::set_permissions(&worker, fs::Permissions::from_mode(0o700)).unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_codegraph"));
    cmd.current_dir(root)
        .env("HOME", base)
        .env("TMPDIR", base)
        .env("CODEGRAPH_NATIVE_RUST", worker)
        .args(["index", "--config"])
        .arg(base.join("settings.toml"));
    cmd
}

#[test]
fn metadata_respects_native_deadline() {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().canonicalize().unwrap();
    let mut cmd = slow_project(&base, "exit 1", 1);
    fs::create_dir_all(base.join("probe/sub/src")).unwrap();
    fs::write(
        base.join("probe/sub/Cargo.toml"),
        "[package]\nname='sub'\nversion='0.1.0'",
    )
    .unwrap();
    fs::write(base.join("probe/sub/src/lib.rs"), "pub fn bar(){}").unwrap();
    fs::write(
        base.join("cargo"),
        "#!/bin/sh\necho yes > \"$HOME/started\"\n/bin/sleep 3\ntouch \"$HOME/late\"\nexit 1\n",
    )
    .unwrap();
    fs::set_permissions(base.join("cargo"), fs::Permissions::from_mode(0o700)).unwrap();
    let out = cmd
        .env("PATH", format!("{}:/bin:/usr/bin", base.display()))
        .output()
        .unwrap();
    assert!(
        out.status.success() && base.join("started").exists(),
        "{out:?}"
    );
    assert!(!base.join("late").exists());
}

#[test]
fn interrupt_reaps_native_worker() {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().canonicalize().unwrap();
    let mut child = slow_project(&base, "echo $$ > ../pid; exec /bin/sleep 10", 20)
        .spawn()
        .unwrap();
    let start = std::time::Instant::now();
    let pid = loop {
        if let Some(pid) = fs::read_to_string(base.join("pid"))
            .ok()
            .and_then(|s| s.trim().parse::<i32>().ok())
        {
            break pid;
        }
        assert!(start.elapsed().as_secs() < 6 && child.try_wait().unwrap().is_none());
        std::thread::sleep(std::time::Duration::from_millis(10));
    };
    // SAFETY: signal our own command and probe its worker.
    unsafe {
        libc::kill(child.id() as i32, libc::SIGINT);
    }
    assert!(!child.wait().unwrap().success());
    let alive = unsafe { libc::kill(pid, 0) == 0 };
    if alive {
        unsafe {
            libc::kill(pid, libc::SIGKILL);
        }
    }
    assert!(!alive);
}
#[test]
fn native_failure_reports_partial_index() {
    let tmp = tempfile::tempdir().unwrap();
    let out = slow_project(&tmp.path().canonicalize().unwrap(), "exit 1", 10)
        .arg("--events")
        .output()
        .unwrap();
    assert!(
        String::from_utf8_lossy(&out.stdout).contains("index.partial"),
        "{out:?}"
    );
}
#[test]
fn partial_native_calls_retain_evidence() {
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path().canonicalize().unwrap();
    let doc = json!({"version":2,"language":"rust","workspaces":[{"files":["src/lib.rs"],"partial":true,"definitions":[
 {"at":[0,1,4],"name":"foo","owner":"","end":1,"test":false},
 {"at":[0,2,4],"name":"bar","owner":"","end":2,"test":false}],"sites":[[[0,1,4],[0,1,11],[0,2,4]]]}]});
    let mut cmd = slow_project(&base, &format!("echo '{doc}'"), 10);
    let root = base.join("probe");
    fs::write(root.join("src/lib.rs"), "fn foo(){ bar(); }\nfn bar(){}").unwrap();
    let index = cmd.output().unwrap();
    assert!(
        index.status.success() && !String::from_utf8_lossy(&index.stderr).contains("Using syntax"),
        "{index:?}"
    );
    let out = Command::new(env!("CARGO_BIN_EXE_codegraph"))
        .current_dir(&root)
        .env("TMPDIR", &base)
        .env("HOME", &base)
        .env("CODEGRAPH_NATIVE_RUST", base.join("worker"))
        .args(["callees", "foo", "--json", "--config"])
        .arg(base.join("settings.toml"))
        .output()
        .unwrap();
    assert!(
        String::from_utf8_lossy(&out.stdout).contains("bar") && out.status.code() == Some(2),
        "{out:?}"
    );
}

#[test]
fn inherited_dependency_configuration_invalidates_native() {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().canonicalize().unwrap();
    let root = base.join("demo");
    fs::create_dir_all(root.join("services/sub/src")).unwrap();
    fs::write(root.join("services/sub/src/lib.rs"), "fn a(){}").unwrap();
    fs::write(
        root.join("services/sub/Cargo.toml"),
        "[package]\nname='demo'\nversion='0.1.0'\n",
    )
    .unwrap();
    fs::write(base.join("settings.toml"), "[rust]\nmode='native'\n").unwrap();
    let worker = base.join("worker");
    fs::write(&worker,r#"#!/bin/sh
echo run >> ../runs
echo '{"version":3,"language":"rust","workspaces":[{"files":["services/sub/src/lib.rs"],"definitions":[],"sites":[],"partial":false}]}'
"#).unwrap();
    fs::set_permissions(&worker, fs::Permissions::from_mode(0o700)).unwrap();
    run(&root, &["index"]);
    fs::create_dir(root.join("services/.cargo")).unwrap();
    fs::write(
        root.join("services/.cargo/config.toml"),
        "[net]\noffline=true",
    )
    .unwrap();
    run(&root, &["index"]);
    assert_eq!(
        fs::read_to_string(base.join("runs"))
            .unwrap()
            .lines()
            .count(),
        2
    );
}
