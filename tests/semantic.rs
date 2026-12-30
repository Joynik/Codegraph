use std::{fs, path::Path, process::Command};
fn run(root: &Path, args: &[&str]) -> String {
    let output = Command::new(env!("CARGO_BIN_EXE_codegraph"))
        .current_dir(root)
        .env("HOME", root)
        .env("TMPDIR", root)
        .args(["--config", "server.toml"])
        .args(args)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    String::from_utf8(output.stdout).unwrap()
}
fn fixture() -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    fs::write(
        p.join("server.toml"),
        "analysis.rust.mode='dynamic'\nrust-lsp.enabled=true\nrust=['python3','peer.py']",
    )
    .unwrap();
    fs::write(
        p.join("lib.rs"),
        "struct A;\nimpl A {fn emit(&self){}}\nfn send(a:A){a.emit()}\n",
    )
    .unwrap();
    fs::write(
        p.join("peer.py"),
        r#"import sys,json
s=sys.stdin.buffer
while h:=s.readline():
 n=int(h.split(b':')[1]);s.readline();q=json.loads(s.read(n));m=q['method']
 with open('events','a') as f: print(m, 'params' in q,file=f)
 if m=='initialized':
  b=json.dumps(dict(jsonrpc="2.0",method="experimental/serverStatus",params=dict(quiescent=True))).encode()
  sys.stdout.buffer.write(f'Content-Length: {len(b)}\r\n\r\n'.encode()+b);sys.stdout.buffer.flush()
 if m=='exit':break
 if 'id' not in q:continue
 p=q.get('params') or {}
 def loc(l,c):
  a=dict(line=l,character=c)
  return dict(uri=p['textDocument']['uri'],range=dict(start=a,end=a))
 r=[]
 if m=='initialize':r={'capabilities':{'definitionProvider':True,'referencesProvider':True}}
 if m=='textDocument/definition':r=[loc(1,11)]
 if m=='textDocument/references' and p['position']['line']==1:r=[loc(2,15)]
 b=json.dumps(dict(jsonrpc='2.0',id=q['id'],result=r)).encode()
 sys.stdout.buffer.write(f'Content-Length: {len(b)}\r\n\r\n'.encode()+b);sys.stdout.buffer.flush()
"#,
    )
    .unwrap();
    d
}
#[test]
fn index_probes_calls_and_omits_shutdown_params() {
    let d = fixture();
    run(d.path(), &["index"]);
    let events = fs::read_to_string(d.path().join("events")).unwrap_or_default();
    assert!(events.contains("textDocument/definition"));
    assert!(events.contains("shutdown False\nexit False"));
}

#[test]
fn references_are_collected_once_per_function() {
    let d = fixture();
    run(d.path(), &["index"]);
    run(d.path(), &["index"]);
    let events = fs::read_to_string(d.path().join("events")).unwrap();
    assert_eq!(events.matches("textDocument/references").count(), 2);
    assert_eq!(events.matches("initialize ").count(), 1);
}

#[test]
fn offline_queries_resolve_names_and_sites_without_starting_a_server() {
    let d = fixture();
    let p = d.path();
    run(p, &["index"]);
    let before = fs::read(p.join("events")).unwrap();
    for (mode, name, expected) in [
        ("def", "lib.rs:3:16", "lib.rs:2:12"),
        ("refs", "emit", "lib.rs:3:16"),
        ("callers", "emit", "send"),
        ("callees", "send", "emit"),
        ("impact", "emit", "send"),
    ] {
        let answer = run(p, &[mode, name, "--context", "1"]);
        assert!(answer.contains(expected), "{answer}");
    }
    assert_eq!(before, fs::read(p.join("events")).unwrap());
}

#[test]
fn scoped_callbacks_and_macro_receivers_keep_distinct_roles() {
    let d = fixture();
    let p = d.path();
    fs::write(p.join("lib.rs"),"struct A;\nimpl A {fn emit(&self){}}\nfn send(a:A){assert!(a.emit()); register(A::emit)}\n").unwrap();
    run(p, &["index"]);
    let direct = run(p, &["callers", "emit"]);
    assert!(
        direct.contains("send") && !direct.contains("callback"),
        "{direct}"
    );
    let all = run(p, &["impact", "emit", "--include-possible"]);
    assert!(
        all.contains("callback?graph") && all.contains("lib.rs:3:45"),
        "{all}"
    );
}

#[test]
fn trait_methods_do_not_claim_concrete_calls() {
    let d = fixture();
    set_policy(d.path(), "indexed");
    let p = d.path();
    fs::write(p.join("lib.rs"),"trait Sink {fn emit(&self);}\nstruct A; impl Sink for A {fn emit(&self){}}\nstruct B; impl B {fn emit(&self){}}").unwrap();
    run(p, &["index"]);
    let out = run(p, &["impact", "Sink.emit", "--include-possible"]);
    assert!(
        out.contains("impl?graph")
            && out.contains("A.emit")
            && !out.contains("B.emit")
            && !out.contains("←"),
        "{out}"
    );
}

#[test]
fn skipped_source_does_not_force_reparse_and_can_recover() {
    let d = fixture();
    let p = d.path();
    run(p, &["init", "--index-only"]);
    fs::write(p.join("bad.rs"), [255]).unwrap();
    run(p, &["index", "--syntax-only"]);
    assert!(run(p, &["index", "--syntax-only"]).contains("updated=0"));
    fs::write(p.join("bad.rs"), "fn valid(){}").unwrap();
    assert!(run(p, &["index", "--syntax-only"]).contains("updated=1"));
    let i = codegraph::Index::current(&p.canonicalize().unwrap()).unwrap();
    assert!(
        i.graph()
            .unwrap()
            .definitions()
            .any(|(_, f)| f.name == "valid")
    );
}
#[test]
fn own_aliases_survive_external_tsconfig() {
    let d = fixture();
    let p = d.path();
    run(p, &["init", "--index-only"]);
    fs::write(
        p.join("tsconfig.json"),
        r#"{"extends":"expo/tsconfig.base","compilerOptions":{"paths":{"@/*":["src/*"]}}}"#,
    )
    .unwrap();
    fs::create_dir(p.join("src")).unwrap();
    fs::write(p.join("src/util.ts"), "export function emit(){}").unwrap();
    fs::write(
        p.join("main.ts"),
        "import {emit} from '@/util';function start(){emit()}",
    )
    .unwrap();
    run(p, &["index", "--syntax-only"]);
    let i = codegraph::Index::current(&p.canonicalize().unwrap()).unwrap();
    let g = i.graph().unwrap();
    let (_, f) = g.definitions().find(|(_, f)| f.name == "start").unwrap();
    assert!(f.calls[0].to.is_some());
}
#[test]
fn invalid_ignore_line_keeps_other_patterns() {
    let d = fixture();
    let p = d.path();
    run(p, &["init", "--index-only"]);
    fs::write(p.join(".gitignore"), "skip.rs\nbroken\\\nother.rs\n").unwrap();
    for name in ["skip.rs", "other.rs"] {
        fs::write(p.join(name), "fn skipped(){}").unwrap();
    }
    run(p, &["index", "--syntax-only"]);
    let i = codegraph::Index::current(&p.canonicalize().unwrap()).unwrap();
    assert!(
        !i.sources()
            .any(|s| s.ends_with("skip.rs") || s.ends_with("other.rs"))
    );
}

#[test]
fn unrelated_language_edits_skip_rust_but_rust_edits_refresh_references() {
    let d = fixture();
    let p = d.path();
    run(p, &["index", "--lang", "rust"]);
    fs::write(p.join("other.ts"), "function send(){}").unwrap();
    run(p, &["index", "--lang", "rust"]);
    assert_eq!(
        fs::read_to_string(p.join("events"))
            .unwrap()
            .matches("initialize ")
            .count(),
        1
    );
    fs::write(p.join("other.rs"), "fn added(){}").unwrap();
    run(p, &["index", "--lang", "rust"]);
    let events = fs::read_to_string(p.join("events")).unwrap();
    assert_eq!(events.matches("initialize ").count(), 2);
    assert_eq!(events.matches("textDocument/references").count(), 5);
    assert_eq!(events.matches("textDocument/definition").count(), 1);
}

#[test]
fn short_idle_indexes_pending_edit_before_worker_exit() {
    check_idle_edit(false);
}

#[test]
fn idle_deadline_flushes_pending_edit() {
    check_idle_edit(true);
}

fn check_idle_edit(expire_now: bool) {
    let d = fixture();
    let p = d.path();
    let peer = p.join("peer.py");
    let script = fs::read_to_string(&peer).unwrap();
    fs::write(
        peer,
        script.replace(
            "'referencesProvider':True",
            "'referencesProvider':True,'textDocumentSync':2",
        ),
    )
    .unwrap();
    run(p, &["init", "--index-only", "--no-skill"]);
    run(p, &["start", "--lang", "rust", "--idle", "1"]);
    fs::write(
        p.join("lib.rs"),
        "struct A;\nimpl A {fn emit(&self){}}\nfn changed(a:A){a.emit()}\n",
    )
    .unwrap();
    if expire_now {
        // Move the deadline to this write, before the first fallback poll.
        let client = fs::read_dir(p.join(".codegraph/cache"))
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .find(|file| {
                file.file_name()
                    .unwrap()
                    .as_encoded_bytes()
                    .starts_with(b"client-idle-")
            })
            .unwrap();
        fs::OpenOptions::new()
            .write(true)
            .open(client)
            .unwrap()
            .set_modified(std::time::SystemTime::UNIX_EPOCH)
            .unwrap();
    }
    let end = std::time::Instant::now() + std::time::Duration::from_secs(6);
    let state = p.join(".codegraph/cache/session-state");
    assert!(state.exists());
    while state.exists() {
        assert!(std::time::Instant::now() < end, "idle worker did not stop");
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let log = fs::read_to_string(p.join("events")).unwrap();
    assert_eq!(log.matches("textDocument/references").count(), 4, "{log}");
    assert_eq!(log.matches("initialize ").count(), 1, "{log}");
    assert!(log.ends_with("exit False\n"), "{log}");
    assert!(run(p, &["callers", "emit"]).contains("changed"));
    assert_eq!(fs::read_to_string(p.join("events")).unwrap(), log);
}

#[test]
fn start_reindexes_edits_and_closes_idle_server() {
    let d = fixture();
    let p = d.path();
    run(p, &["start", "--lang", "rust", "--idle", "2"]);
    let events = || fs::read_to_string(p.join("events")).unwrap();
    assert_eq!(events().matches("textDocument/references").count(), 2);
    fs::write(
        p.join("lib.rs"),
        "struct A;\nimpl A {fn emit(&self){}}\nfn changed(a:A){a.emit()}\n",
    )
    .unwrap();
    let until = std::time::Instant::now() + std::time::Duration::from_secs(8);
    loop {
        let log = events();
        if log.matches("textDocument/references").count() == 4 && log.ends_with("exit False\n") {
            break;
        }
        assert!(std::time::Instant::now() < until, "{log}");
        std::thread::sleep(std::time::Duration::from_millis(40));
    }
    let before = events();
    assert!(run(p, &["callers", "emit"]).contains("changed"));
    assert_eq!(before, events());
}

#[test]
fn status_reports_stale_and_corrupt_data_without_server_start() {
    let d = fixture();
    let p = d.path();
    run(p, &["init", "--index-only"]);
    run(p, &["index"]);
    let status = || {
        serde_json::from_str::<serde_json::Value>(&run(p, &["index", "--status", "--json"]))
            .unwrap()
    };
    let before = fs::read(p.join("events")).unwrap();
    assert_eq!(status()["languages"]["rust"]["confirmed_pairs"], 1);
    fs::write(p.join(".codegraph/cache/semantic-1-rust"), "broken").unwrap();
    assert_eq!(status()["languages"]["rust"]["state"], "invalid");
    fs::write(p.join("lib.rs"), "fn other(){}").unwrap();
    assert_eq!(status()["index"], "stale-or-invalid");
    assert_eq!(before, fs::read(p.join("events")).unwrap());
}

#[test]
fn foreground_honors_interrupt_after_server_shutdown() {
    use std::process::Stdio;
    let d = fixture();
    let p = d.path();
    let mut child = Command::new(env!("CARGO_BIN_EXE_codegraph"))
        .current_dir(p)
        .env("HOME", p)
        .env("TMPDIR", p)
        .args([
            "start",
            "--foreground",
            "--idle",
            "1",
            "--config",
            "server.toml",
            "--lang",
            "rust",
        ])
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let until = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !fs::read_to_string(p.join("events")).is_ok_and(|s| s.ends_with("exit False\n")) {
        if std::time::Instant::now() >= until {
            let _ = child.kill();
            let _ = child.wait();
            panic!("missing server shutdown");
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    // SAFETY: the test owns this unreaped child.
    unsafe {
        libc::kill(child.id() as i32, libc::SIGINT);
    }
    while child.try_wait().unwrap().is_none() {
        if std::time::Instant::now() >= until {
            let _ = child.kill();
            let _ = child.wait();
            panic!("watch ignored SIGINT");
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
}

#[test]
fn server_creating_cargo_lock_during_initialization_publishes_valid_layer() {
    let d = fixture();
    let p = d.path();
    let peer = p.join("peer.py");
    let code = fs::read_to_string(&peer).unwrap();
    fs::write(peer, format!("open('Cargo.lock','a').close()\n{code}")).unwrap();
    run(p, &["index"]);
    let status: serde_json::Value =
        serde_json::from_str(&run(p, &["index", "--status", "--json"])).unwrap();
    assert_eq!(status["languages"]["rust"]["state"], "current");
}

#[test]
fn indexed_qualified_method_wins_over_unrelated_declarations() {
    let d = fixture();
    let root = d.path();
    fs::write(root.join("other.ts"), "export function emit() {}").unwrap();
    run(root, &["index", "--lang", "rust"]);
    let before = fs::read(root.join("events")).unwrap();
    let answer = run(root, &["impact", "A.emit", "--effects"]);
    assert!(answer.contains("send"), "{answer}");
    assert_eq!(fs::read(root.join("events")).unwrap(), before);
}

#[test]
fn cold_rust_project_reuses_live_server_unless_explicitly_disabled() {
    let d = fixture();
    let root = d.path();
    fs::write(
        root.join("Cargo.toml"),
        "[package]\nname='example'\nversion='0.1.0'\n",
    )
    .unwrap();
    // Query inside the identifier so syntax cannot answer at the exact token start.
    for line in ["lib.rs:2:13", "lib.rs:3:17"] {
        assert!(run(root, &["def", line]).contains("lib.rs:2:12"));
    }
    let starts = || {
        fs::read_to_string(root.join("events"))
            .unwrap()
            .matches("initialize ")
            .count()
    };
    assert_eq!(starts(), 1);
    run(root, &["def", "lib.rs:2:13", "--idle", "0"]);
    assert_eq!(starts(), 2);
}

#[test]
fn replacing_server_script_invalidates_an_unchanged_project() {
    let d = fixture();
    let p = d.path();
    run(p, &["index"]);
    let peer = p.join("peer.py");
    let updated = fs::read_to_string(&peer)
        .unwrap()
        .replace("loc(2,15)", "loc(2,16)");
    fs::write(peer, updated).unwrap();
    run(p, &["index"]);
    assert!(run(p, &["refs", "emit"]).contains("lib.rs:3:17"));
}

#[test]
fn live_refs_skip_source_reads_for_omitted_sites() {
    let d = fixture();
    let p = d.path();
    let script = p.join("peer.py");
    fs::write(
        &script,
        fs::read_to_string(&script)
            .unwrap()
            .replace("[loc(2,15)]", "[loc(2,15),loc(50,1)]"),
    )
    .unwrap();
    let o = Command::new(env!("CARGO_BIN_EXE_codegraph"))
        .current_dir(p)
        .env("TMPDIR", p)
        .env("HOME", p)
        .args([
            "refs",
            "lib.rs:2:12",
            "--config",
            "server.toml",
            "--no-index",
            "--json",
            "--max-results",
            "1",
        ])
        .output()
        .unwrap();
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(v["rows"][0]["site"], "lib.rs:3:16", "{v}");
    assert_eq!(v["omitted"], 1);
    assert_eq!(o.status.code(), Some(2));
}

#[test]
fn warm_start_accepts_first_cargo_lock_from_new_server() {
    let d = fixture();
    let p = d.path();
    let peer = p.join("peer.py");
    let script = fs::read_to_string(&peer).unwrap();
    fs::write(peer, format!("open('Cargo.lock','a').close()\n{script}")).unwrap();
    run(p, &["start", "--lang", "rust", "--idle", "1"]);
    let status: serde_json::Value =
        serde_json::from_str(&run(p, &["index", "--status", "--json"])).unwrap();
    assert_eq!(status["languages"]["rust"]["state"], "current", "{status}");
}

#[test]
fn semantic_index_survives_changes_to_codex_helper_directories() {
    let d = fixture();
    let root = d.path();
    let path = std::env::var_os("PATH").unwrap();
    for i in 1..=2 {
        let helper = root.join(format!(".codex/tmp/arg0-macos/codex-arg0{i}"));
        fs::create_dir_all(&helper).unwrap();
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_codegraph"));
        cmd.current_dir(root)
            .env("HOME", root)
            .env("TMPDIR", root)
            .env(
                "PATH",
                std::env::join_paths(std::iter::once(helper).chain(std::env::split_paths(&path)))
                    .unwrap(),
            )
            .args(["index", "--config", "server.toml"]);
        if i == 1 {
            assert!(cmd.output().unwrap().status.success());
        }
        let result = cmd.args(["--status", "--json"]).output().unwrap();
        let status: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
        assert_eq!(status["languages"]["rust"]["state"], "current");
    }
}

#[test]
fn offline_reader_reuses_host_index_but_rejects_changed_rustflags() {
    let d = fixture();
    let root = d.path();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_codegraph"));
    cmd.current_dir(root)
        .env("HOME", root)
        .env("TMPDIR", root)
        .env_remove("CODEX_SANDBOX_NETWORK_DISABLED")
        .env_remove("RUSTFLAGS")
        .args(["--config", "server.toml", "index"]);
    assert!(cmd.output().unwrap().status.success());
    let events = fs::read(root.join("events")).unwrap();
    let result = Command::new(env!("CARGO_BIN_EXE_codegraph"))
        .current_dir(root)
        .env("HOME", root)
        .env("TMPDIR", root)
        .env_remove("RUSTFLAGS")
        .env("CODEX_SANDBOX_NETWORK_DISABLED", "1")
        .args(["--config", "server.toml", "impact", "emit"])
        .output()
        .unwrap();
    assert!(result.status.success() && String::from_utf8_lossy(&result.stdout).contains("send"));
    assert_eq!(events, fs::read(root.join("events")).unwrap());
    cmd.env("CODEX_SANDBOX_NETWORK_DISABLED", "1")
        .args(["--status", "--json"]);
    for expected in ["current", "stale"] {
        let output = cmd.output().unwrap();
        let status: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(status["languages"]["rust"]["state"], expected);
        cmd.env("RUSTFLAGS", "--cfg changed");
    }
}

#[test]
fn cargo_config_without_extension_invalidates_saved_edges() {
    let dir = fixture();
    let p = dir.path();
    run(p, &["init", "--index-only", "--no-skill"]);
    run(p, &["index"]);
    fs::create_dir(p.join(".cargo")).unwrap();
    fs::write(p.join(".cargo/config"), "[build]\njobs=2").unwrap();
    let status = || {
        serde_json::from_str::<serde_json::Value>(&run(p, &["index", "--status", "--json"]))
            .unwrap()
    };
    assert_eq!(status()["languages"]["rust"]["state"], "stale");
    run(p, &["index"]);
    assert_eq!(status()["languages"]["rust"]["state"], "current");
}

#[test]
fn dev_diff_includes_current_semantic_edges_and_drops_stale_ones() {
    let d = fixture();
    let p = d.path();
    let config = p.join(".config/codegraph");
    fs::create_dir_all(&config).unwrap();
    fs::copy(p.join("server.toml"), config.join("config.toml")).unwrap();
    fs::write(p.join("lib.rs"),"struct A;\nimpl A {fn emit(&self){}}\nfn send(a:T){a.emit()}\nstruct B; impl B {fn emit(&self){}}").unwrap();
    fs::write(
        p.join("graph.json"),
        serde_json::json!({"nodes":[
      {"id":"a","label":"emit()","source_file":"lib.rs","source_location":"L2"},
      {"id":"b","label":"send()","source_file":"lib.rs","source_location":"L3"}
    ],"links":[{"source":"b","target":"a","relation":"calls"}]})
        .to_string(),
    )
    .unwrap();
    let dev = |args: &[&str]| {
        let out = Command::new(env!("CARGO_BIN_EXE_codegraph"))
            .current_dir(p)
            .env("HOME", p)
            .env("TMPDIR", p)
            .arg("dev")
            .args(args)
            .arg("--json")
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        serde_json::from_slice::<serde_json::Value>(&out.stdout).unwrap()
    };
    let diff = || dev(&["diff", "difference", "--graph", "graph.json"]);
    assert_eq!(diff()["shared"]["pairs"], 0);
    run(p, &["index", "--lang", "rust"]);
    let before = fs::read(p.join("events")).unwrap();
    let current = diff();
    assert_eq!(current["shared"]["pairs"], 1, "{current}");
    assert_eq!(current["codegraph"]["syntax_pairs"], 0);
    assert_eq!(current["codegraph"]["confirmed_pairs"], 1);
    assert_eq!(current["shared"]["confirmed_pairs"], 1);
    assert_eq!(
        current["details"]["pairs"]["graphify_only"],
        serde_json::json!([])
    );
    assert_eq!(dev(&["stats"])["codegraph"]["pairs"], 1);
    fs::write(p.join("Cargo.lock"), "version = 4").unwrap();
    let stale = diff();
    assert_eq!(stale["shared"]["pairs"], 0);
    assert!(!stale["warnings"].as_array().unwrap().is_empty());
    assert_eq!(fs::read(p.join("events")).unwrap(), before);
}

#[test]
fn coverage_warning_points_to_skipped_file_examples() {
    let dir = fixture();
    let p = dir.path();
    fs::write(p.join("bad.rs"), [255]).unwrap();
    let result = Command::new(env!("CARGO_BIN_EXE_codegraph"))
        .current_dir(p)
        .env("HOME", p)
        .env("TMPDIR", p)
        .args(["index", "--syntax-only"])
        .output()
        .unwrap();
    assert!(result.status.success());
    let err = String::from_utf8(result.stderr).unwrap();
    assert!(err.contains("codegraph index --status"), "{err}");
    assert!(run(p, &["index", "--status"]).contains("bad.rs"));
}

#[test]
fn watch_syncs_changed_sources_and_restarts_for_configuration() {
    let d = fixture();
    let p = d.path();
    run(p, &["init", "--index-only", "--no-skill"]);
    let peer = p.join("peer.py");
    let script = fs::read_to_string(&peer).unwrap();
    fs::write(
        peer,
        script.replace(
            "'referencesProvider':True",
            "'referencesProvider':True,'textDocumentSync':2",
        ),
    )
    .unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_codegraph"))
        .current_dir(p)
        .env("HOME", p)
        .env("TMPDIR", p)
        .args([
            "start",
            "--foreground",
            "--config",
            "server.toml",
            "--lang",
            "rust",
        ])
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let layer = p.join(".codegraph/cache/semantic-1-rust");
    let wait = |old: Option<Vec<u8>>| {
        let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            if let Ok(bytes) = fs::read(&layer)
                && Some(&bytes) != old.as_ref()
            {
                return Some(bytes);
            }
            if std::time::Instant::now() > until {
                return None;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    };
    let first = wait(None);
    fs::write(
        p.join("lib.rs"),
        "struct A;\nimpl A {fn emit(&self){}}\nfn changed(a:A){a.emit()}\n",
    )
    .unwrap();
    let second = wait(first.clone());
    fs::write(p.join("Cargo.lock"), "version = 4\n").unwrap();
    let third = wait(second.clone());
    // SAFETY: the test owns the unreaped watcher process.
    unsafe {
        libc::kill(child.id() as i32, libc::SIGINT);
    }
    child.wait().unwrap();
    let events = fs::read_to_string(p.join("events")).unwrap();
    assert!(
        first.is_some() && second.is_some() && third.is_some(),
        "{events}"
    );
    assert_eq!(events.matches("initialize ").count(), 2, "{events}");
    assert_eq!(
        events.matches("textDocument/didChange").count(),
        1,
        "{events}"
    );
}

#[test]
fn incremental_refresh_keeps_unrelated_links_and_rechecks_binding_changes() {
    let d = fixture();
    let p = d.path();
    let peer = p.join("peer.py");
    let script = fs::read_to_string(&peer).unwrap();
    fs::write(
        peer,
        script
            .replace(
                "and p['position']['line']==1",
                "and p['textDocument']['uri'].endswith('/lib.rs') and p['position']['line']==1",
            )
            .replace(
                "'referencesProvider':True",
                "'referencesProvider':True,'textDocumentSync':2",
            ),
    )
    .unwrap();
    let file = p.join("leaf.rs");
    fs::write(&file, "fn original(){}\n").unwrap();
    run(p, &["init", "--index-only", "--no-skill"]);
    run(p, &["start", "--lang", "rust", "--idle", "2"]);
    let layer = p.join(".codegraph/cache/semantic-1-rust");
    let mut prev = fs::read(&layer).unwrap();
    let count = || {
        fs::read_to_string(p.join("events"))
            .unwrap()
            .matches("textDocument/references")
            .count()
    };
    assert_eq!(count(), 3);
    let mut update = |text: &str| {
        fs::write(&file, text).unwrap();
        let end = std::time::Instant::now() + std::time::Duration::from_secs(8);
        loop {
            let next = fs::read(&layer).unwrap();
            if next != prev {
                prev = next;
                return count();
            }
            assert!(
                std::time::Instant::now() < end,
                "{text}: {}",
                fs::read_to_string(p.join("events")).unwrap()
            );
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    };
    assert_eq!(update("fn original(){}\n\n"), 3);
    assert_eq!(update("fn original(){}\nfn independent(){}\n"), 5);
    assert!(run(p, &["refs", "emit"]).contains("lib.rs:3:16"));
    assert_eq!(
        update("use crate::A;\nfn original(){}\nfn independent(){}\n"),
        9
    );
}

#[test]
fn lifecycle_terminal_keeps_watch_after_lsp_idle() {
    let d = fixture();
    let p = d.path();
    run(p, &["init", "--index-only", "--no-skill"]);
    let out=Command::new("python3").current_dir(p).env("HOME",p).env("TMPDIR",p).args(["-c",r#"
import os,pty,subprocess,sys,time,select,fcntl
from pathlib import Path
def until(predicate):
    end=time.monotonic()+8
    while not predicate():
        if time.monotonic()>end: raise AssertionError(Path('events').read_text())
        time.sleep(.03)
pid,master=pty.fork()
if not pid:
    subprocess.run([sys.argv[1],'start','--config','server.toml','--idle','1','--lang','rust'],check=True)
    print('prompt-returned',flush=True)
    os.read(0,1)
    os._exit(0)
try:
    data=b''
    while b'prompt-returned' not in data:
        assert select.select([master],[],[],8)[0],data
        data+=os.read(master,4096)
    until(lambda:'exit False' in Path('events').read_text())
    Path('lib.rs').write_text('fn wake_up() {}\n')
    until(lambda:Path('events').read_text().count('initialize True')>=2)
    until(lambda:b'wake_up' in Path('.codegraph/cache/sources').read_bytes() or b'wake_up' in Path('.codegraph/cache/changes').read_bytes())
    assert b'Watch mode active' in data,data
finally:
    os.close(master)
    os.waitpid(pid,0)
def stopped():
    with open('.codegraph/cache/watch-owner') as f:
        try:fcntl.flock(f,fcntl.LOCK_EX|fcntl.LOCK_NB)
        except BlockingIOError:return False
        return True
until(stopped)
"#,env!("CARGO_BIN_EXE_codegraph")]).output().unwrap();
    assert!(out.status.success(), "{out:?}");
}

#[test]
fn lifecycle_editor_receives_progress_updates_and_stop() {
    let d = fixture();
    let p = d.path();
    let out=Command::new("python3").current_dir(p).env("HOME",p).env("TMPDIR",p).args(["-c",r#"
import json,signal,sys,subprocess,select
from pathlib import Path
p=subprocess.Popen([sys.argv[1],'start','--foreground','--config','server.toml','--lang','rust','--events'],stdout=subprocess.PIPE,bufsize=0)
def event():
    assert select.select([p.stdout],[],[],10)[0]
    e=json.loads(p.stdout.readline())
    assert e['version']==1
    return e['event']
try:
    assert event()=='start.started'
    assert event()=='index.completed'
    assert event()=='server.ready'
    assert event()=='watch.started'
    Path('lib.rs').write_text('fn changed() {}\n')
    assert event()=='index.updated'
    p.send_signal(signal.SIGTERM)
    assert event()=='watch.stopped'
    assert p.wait(timeout=5)==0
finally:
    if p.poll() is None:
        p.kill()
        p.wait()
"#,env!("CARGO_BIN_EXE_codegraph")]).output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn lifecycle_events_separate_startup_from_live_observation() {
    let d = fixture();
    let p = d.path();
    let events = |args: &[&str]| {
        run(p, args)
            .lines()
            .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
            .collect::<Vec<_>>()
    };
    let index = events(&["index", "--syntax-only", "--events"]);
    assert_eq!(index.len(), 2);
    assert_eq!(index[0]["event"], "index.started");
    assert_eq!(index[0]["syntax_only"], true);
    assert_eq!(index[1]["event"], "index.completed");
    assert!(!p.join("events").exists());
    let startup = events(&[
        "start",
        "--lang",
        "rust",
        "--no-index",
        "--idle",
        "1",
        "--events",
    ]);
    assert_eq!(startup.len(), 2);
    assert_eq!(startup[0]["event"], "start.started");
    assert_eq!(startup[1]["event"], "server.ready");
    assert_eq!(startup[1]["language"], "rust");
}

#[test]
fn lifecycle_failed_server_keeps_index_events_machine_readable() {
    let d = fixture();
    let p = d.path();
    fs::write(
        p.join("server.toml"),
        "analysis.rust.mode='dynamic'\nrust-lsp.enabled=true\nrust=['python3','-c','exit(1)']",
    )
    .unwrap();
    let index = run(p, &["index", "--lang", "rust", "--events"]);
    let last: serde_json::Value = serde_json::from_str(index.lines().last().unwrap()).unwrap();
    assert_eq!(last["event"], "index.partial");
    let out = Command::new(env!("CARGO_BIN_EXE_codegraph"))
        .current_dir(p)
        .env("HOME", p)
        .env("TMPDIR", p)
        .args([
            "start",
            "--lang",
            "rust",
            "--config",
            "server.toml",
            "--events",
        ])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let rows = String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .map(|s| serde_json::from_str::<serde_json::Value>(s).unwrap()["event"].clone())
        .collect::<Vec<_>>();
    assert!(
        rows.contains(&serde_json::json!("server.failed")),
        "{rows:?}"
    );
    assert!(rows.contains(&serde_json::json!("watch.started")));
    let status: serde_json::Value = serde_json::from_str(&run(p, &["status", "--json"])).unwrap();
    assert_eq!(status["analysis"]["rust"]["effective"], "syntax");
    assert!(run(p, &["callers", "emit"]).contains("send"));
    run(p, &["stop", "--all"]);
}

#[test]
fn project_clients_share_a_worker_and_stop_independently() {
    let d = fixture();
    let p = d.path();
    run(p, &["init", "--index-only", "--no-skill"]);
    let out = Command::new("python3")
        .current_dir(p)
        .env("HOME", p)
        .env("TMPDIR", p)
        .args([
            "-c",
            r#"
import json,subprocess,sys,select,signal,time
from pathlib import Path
cg=[sys.argv[1],'--config','server.toml','--lang','rust']
def cli(*args):
    return json.loads(subprocess.check_output(cg+list(args)+['--json'],timeout=10))
def wait_for(predicate):
    end=time.monotonic()+6
    while True:
        state=cli('status')
        if predicate(state):return state
        assert time.monotonic()<end,state
        time.sleep(.05)
assert not cli('status')['running']
editor=subprocess.Popen(cg+['start','--foreground','--events'],stdout=subprocess.PIPE,bufsize=0)
try:
    while True:
        assert select.select([editor.stdout],[],[],8)[0]
        if json.loads(editor.stdout.readline())['event']=='watch.started':break
    first=cli('status')
    assert first['running'] and first['servers']['rust']=='ready',first
    assert cli('start','--detach')['hook_timeout_minutes']==30
    state=wait_for(lambda s:len(s['clients'])==2)
    assert first['pid']==state['pid']
    editor.terminate()
    assert editor.wait(6)==0
    state=wait_for(lambda s:len(s['clients'])==1)
    assert state['running'] and state['clients'][0]['kind']=='hook'
    assert Path('events').read_text().count('initialize True')==1
    cli('stop','--detach')
    wait_for(lambda s:not s['running'])
    cli('start','--detach')
    wait_for(lambda s:s['watch'])
    import os
    lease=next(Path('.codegraph/cache').glob('client-hook-*'))
    def age(seconds):
        stamp=time.time()-seconds
        os.utime(lease,(stamp,stamp))
    age(1500)
    assert cli('status')['watch']
    assert time.time()-lease.stat().st_mtime>1400
    subprocess.check_call(cg+['callers','A.emit'],timeout=5)
    assert time.time()-lease.stat().st_mtime<10
    age(1801)
    wait_for(lambda s:not s['running'])
    assert not lease.exists()
    assert 'Stopped · Watch OFF · Index current' in subprocess.check_output(cg+['status'],text=True)
finally:
    if editor.poll() is None:
        editor.kill()
        editor.wait()
    cli('stop','--all')
"#,
            env!("CARGO_BIN_EXE_codegraph"),
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn hook_minutes_inherit_and_override_without_changing_idle_seconds() {
    let d = fixture();
    let p = d.path();
    run(p, &["init", "--index-only", "--no-skill"]);
    let global = p.join(".config/codegraph/config.toml");
    let local = p.join(".codegraph/config.toml");
    let cli = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_codegraph"))
            .current_dir(p)
            .env("HOME", p)
            .env("TMPDIR", p)
            .args(args)
            .output()
            .unwrap()
    };
    for file in [&local, &global] {
        assert!(
            fs::read_to_string(file)
                .unwrap()
                .contains("# hook_timeout_minutes = 30")
        )
    }
    fs::write(
        global,
        "analysis.rust.mode='dynamic'\nrust-lsp.enabled=true\nrust=['python3','peer.py']\n[session]\nhook_timeout_minutes = 12",
    )
    .unwrap();
    for (minutes, value) in [(12, "[session]"), (3, "[session]\nhook_timeout_minutes=3")] {
        fs::write(&local, value).unwrap();
        let out = cli(&["start", "--detach", "--lang", "rust", "--json"]);
        assert!(out.status.success(), "{out:?}");
        let row: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(row["hook_timeout_minutes"], minutes);
        assert!(cli(&["stop", "--all"]).status.success());
    }
    fs::write(local, "[session]\nhook_timeout_minutes=0").unwrap();
    assert!(!cli(&["start", "--detach"]).status.success());
    assert!(!cli(&["index", "--watch"]).status.success());
}

#[test]
fn initialization_preserves_live_session_control() {
    let d = fixture();
    let p = d.path();
    run(p, &["start", "--lang", "rust", "--idle", "10"]);
    run(p, &["init", "--index-only", "--no-skill"]);
    let status = run(p, &["status", "--json"]);
    run(p, &["stop", "--all"]);
    assert!(status.contains("\"running\":true"), "{status}");
    assert!(
        fs::read_to_string(p.join("events"))
            .unwrap()
            .contains("exit False")
    );
    run(p, &["start", "--lang", "rust", "--idle", "10"]);
    run(p, &["stop", "--all"]);
}

#[test]
fn safe_rejects_session_control_without_creating_state() {
    let d = fixture();
    for args in [vec!["--safe", "status"], vec!["--safe", "stop", "--all"]] {
        let out = Command::new(env!("CARGO_BIN_EXE_codegraph"))
            .current_dir(d.path())
            .env("HOME", d.path())
            .env("TMPDIR", d.path())
            .args(args)
            .output()
            .unwrap();
        assert!(!out.status.success());
    }
    assert!(!d.path().read_dir().unwrap().any(|e| {
        e.unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with("codegraph-index-")
    }));
}

#[test]
fn shared_start_keeps_the_parent_workspace() {
    let d = fixture();
    let p = d.path();
    fs::write(p.join("Cargo.toml"), "[workspace]").unwrap();
    let sub = p.join("src");
    fs::create_dir(&sub).unwrap();
    fs::rename(p.join("lib.rs"), sub.join("lib.rs")).unwrap();
    fs::write(
        sub.join("server.toml"),
        format!(
            "analysis.rust.mode='dynamic'\nrust-lsp.enabled=true\nrust=['python3','{}/peer.py']",
            p.display()
        ),
    )
    .unwrap();
    run(&sub, &["start", "--lang", "rust", "--idle", "5"]);
    run(&sub, &["stop", "--all"]);
    assert!(p.join("events").is_file());
}

#[test]
fn shared_start_checks_search_path_before_claiming_readiness() {
    let d = fixture();
    let p = d.path();
    run(p, &["start", "--lang", "rust", "--idle", "5"]);
    let result = Command::new(env!("CARGO_BIN_EXE_codegraph"))
        .current_dir(p)
        .env("HOME", p)
        .env("TMPDIR", p)
        .env(
            "PATH",
            format!("{}:{}", p.display(), std::env::var("PATH").unwrap()),
        )
        .args(["start", "--config", "server.toml", "--lang", "rust"])
        .output()
        .unwrap();
    run(p, &["stop", "--all"]);
    assert!(
        !result.status.success() && String::from_utf8_lossy(&result.stderr).contains("environment"),
        "{result:?}"
    );
}

#[test]
fn shared_start_releases_idle_server_with_pending_enrichment() {
    let d = fixture();
    let p = d.path();
    let mut args = vec![
        "start", "--lang", "rust", "--idle", "1", "--detach", "--enrich",
    ];
    // Missing targets are skipped one at a time, keeping the plan pending past idle.
    args.extend(["missing.rs:1:1"; 8]);
    run(p, &args);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(6);
    let status =
        || serde_json::from_str::<serde_json::Value>(&run(p, &["status", "--json"])).unwrap();
    while !status()["watch"].as_bool().unwrap() {
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let idle = std::time::Instant::now() + std::time::Duration::from_millis(1700);
    while status()["servers"]["rust"] != "idle" && std::time::Instant::now() < idle {
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let after = status();
    run(p, &["stop", "--all"]);
    assert_eq!(after["servers"]["rust"], "idle");
}

#[test]
fn nested_roots_keep_independent_semantic_layers() {
    let d = fixture();
    let p = d.path();
    for dir in ["one", "two"] {
        fs::create_dir(p.join(dir)).unwrap();
        fs::write(p.join(dir).join("Cargo.toml"), "[workspace]").unwrap();
        fs::copy(p.join("lib.rs"), p.join(dir).join("lib.rs")).unwrap();
        fs::copy(p.join("peer.py"), p.join(dir).join("peer.py")).unwrap();
    }
    fs::write(
        p.join("python-peer.py"),
        fs::read_to_string(p.join("peer.py"))
            .unwrap()
            .replace("'events'", "'python-events'"),
    )
    .unwrap();
    fs::write(
        p.join("server.toml"),
        "analysis.rust.mode='indexed'\nrust-lsp.enabled=true\nrust=['python3','peer.py']\nanalysis.python.mode='dynamic'\npython-lsp.enabled=true\npython=['python3','python-peer.py']",
    )
    .unwrap();
    fs::write(
        p.join("main.py"),
        "\ndef one(): pass\ndef two():     one()\n",
    )
    .unwrap();
    let events = run(p, &["index", "--events"]);
    assert!(!events.contains("index.partial"), "{events}");
    let status: serde_json::Value =
        serde_json::from_str(&run(p, &["index", "--status", "--json"])).unwrap();
    assert_eq!(
        status["languages"]["python"]["state"], "current",
        "{status}"
    );
    let rust = &status["languages"]["rust"];
    assert_eq!(rust["state"], "current", "{status}");
    assert_eq!(rust["workspaces"].as_array().unwrap().len(), 3);
    assert_eq!(rust["definitions"], 6);
    for dir in ["", "one", "two"] {
        let log = fs::read_to_string(p.join(dir).join("events")).unwrap();
        assert_eq!(log.matches("textDocument/references").count(), 2, "{dir}");
    }
    let rows: serde_json::Value = serde_json::from_str(&run(
        p,
        &["watch", "--lang", "rust", "--json", "--idle", "10"],
    ))
    .unwrap();
    let state: serde_json::Value = serde_json::from_str(&run(p, &["status", "--json"])).unwrap();
    run(p, &["stop", "--all"]);
    assert_eq!(rows.as_array().unwrap().len(), 3);
    assert_eq!(state["partial"], false, "{state}");
    assert_eq!(state["servers"]["rust"], "ready");
}

#[test]
fn missing_nested_server_does_not_disable_healthy_workspace() {
    let d = fixture();
    let p = d.path();
    let child = p.join("child");
    fs::create_dir(&child).unwrap();
    fs::write(child.join("Cargo.toml"), "[workspace]").unwrap();
    fs::copy(p.join("lib.rs"), child.join("lib.rs")).unwrap();
    // The configured relative server script exists only in the parent.
    let rows: serde_json::Value = serde_json::from_str(&run(
        p,
        &["start", "--lang", "rust", "--idle", "10", "--json"],
    ))
    .unwrap();
    let state: serde_json::Value = serde_json::from_str(&run(p, &["status", "--json"])).unwrap();
    run(p, &["stop", "--all"]);
    assert_eq!(rows[0]["ready"], true, "{rows}");
    assert!(rows[0].get("error").is_none(), "{rows}");
    assert_eq!(rows[1]["effective"], "syntax", "{rows}");
    assert_eq!(state["watch"], true);
    assert_eq!(state["partial"], true);
    assert_eq!(state["languages"]["rust"]["state"], "partial", "{state}");
    assert_eq!(state["languages"]["rust"]["definitions"], 2);
}

#[test]
fn transient_initial_warmup_retries_without_file_changes() {
    let d = fixture();
    let p = d.path();
    let peer = p.join("peer.py");
    let script=fs::read_to_string(&peer).unwrap().replace(" r=[]",r#" if m=='textDocument/references' and not globals().get('failed'):
  failed=True
  b=json.dumps(dict(jsonrpc='2.0',id=q['id'],error=dict(code=-32603,message='temporary failure'))).encode()
  sys.stdout.buffer.write(f'Content-Length: {len(b)}\r\n\r\n'.encode()+b);sys.stdout.buffer.flush()
  continue
 r=[]"#);
    fs::write(peer, script).unwrap();
    let events = run(p, &["start", "--lang", "rust", "--events", "--idle", "6"]);
    let until = std::time::Instant::now() + std::time::Duration::from_secs(4);
    let status = loop {
        let v: serde_json::Value = serde_json::from_str(&run(p, &["status", "--json"])).unwrap();
        if v["partial"] == false || std::time::Instant::now() >= until {
            break v;
        }
        std::thread::sleep(std::time::Duration::from_millis(80));
    };
    run(p, &["stop", "--all"]);
    assert!(events.contains("index.partial"), "{events}");
    assert_eq!(status["languages"]["rust"]["state"], "current", "{status}");
    assert_eq!(status["partial"], false);
}

#[test]
fn concurrent_rust_clients_share_across_agent_and_terminal_scopes() {
    let d = fixture();
    let p = d.path();
    let peer = p.join("peer.py");
    let script = fs::read_to_string(&peer).unwrap();
    fs::write(peer, format!("open('Cargo.lock','a').close()\n{script}")).unwrap();
    let launch = |name: &str, idle: &str| {
        Command::new(env!("CARGO_BIN_EXE_codegraph"))
            .current_dir(p)
            .env("HOME", p)
            .env("TMPDIR", p)
            .env("CODEX_THREAD_ID", name)
            .env("CODEGRAPH_SESSION", name)
            .args([
                "--config",
                "server.toml",
                "refs",
                "lib.rs:2:12",
                "--idle",
                idle,
                "--no-index",
            ])
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap()
    };
    let children = [launch("a", "2"), launch("b", "3")];
    for child in children {
        let out = child.wait_with_output().unwrap();
        assert!(
            out.status.success() && String::from_utf8_lossy(&out.stdout).contains("lib.rs:3:16"),
            "{out:?}"
        );
    }
    let starts = || {
        fs::read_to_string(p.join("events"))
            .unwrap()
            .matches("initialize ")
            .count()
    };
    assert_eq!(starts(), 1);
    run(p, &["index"]);
    assert_eq!(starts(), 1);
    run(p, &["start", "--lang", "rust", "--idle", "2"]);
    let before = starts();
    assert!(launch("c", "3").wait().unwrap().success());
    assert_eq!(starts(), before);
    run(p, &["stop", "--all"]);
}

#[test]
fn idle_timeouts_merge_per_language_and_report_effective_watcher_values() {
    let d = fixture();
    let p = d.path();
    run(p, &["init", "--index-only", "--no-skill"]);
    let global = p.join(".config/codegraph/config.toml");
    let local = p.join(".codegraph/config.toml");
    let cli = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_codegraph"))
            .current_dir(p)
            .env("HOME", p)
            .env("TMPDIR", p)
            .args(args)
            .output()
            .unwrap()
    };
    let json = |args: &[&str]| {
        let out = cli(args);
        assert!(out.status.success(), "{out:?}");
        serde_json::from_slice::<serde_json::Value>(&out.stdout).unwrap()
    };
    let start = ["start", "--json", "--lang", "rust"];
    fs::write(
        &global,
        "analysis.rust.mode='dynamic'\nrust-lsp.enabled=true\nrust=['python3','peer.py']",
    )
    .unwrap();
    assert_eq!(json(&start)["idle"], 1800);
    assert!(cli(&["stop", "--all"]).status.success());
    fs::write(
        &global,
        "analysis.rust.mode='dynamic'\nrust-lsp.enabled=true\nrust=['python3','peer.py']\n[idle_timeout]\nrust=601\npython=17",
    )
    .unwrap();
    fs::write(&local, "[idle_timeout]\npython=2").unwrap();
    assert_eq!(json(&start)["idle"], 601);
    fs::write(&local, "[idle_timeout]\nrust=123").unwrap();
    assert_eq!(json(&start)["idle"], 123);
    assert_eq!(
        json(&["start", "--lang", "rust", "--idle", "1840", "--json"])["idle"],
        1840
    );
    let status = json(&["status", "--json"]);
    assert_eq!(status["server_idle_seconds"], 1840);
    assert_eq!(status["idle_timeout"]["rust"], 1840);
    assert!(cli(&["stop", "--all"]).status.success());
    for bad in ["rust=-1", "rust=0", "python=1.5", "unknown=2", "swift='60'"] {
        fs::write(&local, format!("[idle_timeout]\n{bad}")).unwrap();
        assert!(!cli(&["start", "--lang", "rust"]).status.success(), "{bad}");
    }
}

#[test]
fn configured_rust_idle_expires_and_restarts_after_inactivity() {
    let d = fixture();
    let p = d.path();
    fs::write(
        p.join("server.toml"),
        "analysis.rust.mode='dynamic'\nrust-lsp.enabled=true\nrust=['python3','peer.py']\n[idle_timeout]\nrust=1",
    )
    .unwrap();
    let query = || run(p, &["refs", "lib.rs:2:12", "--no-index"]);
    let events = || fs::read_to_string(p.join("events")).unwrap();
    query();
    query();
    assert_eq!(events().matches("initialize ").count(), 1);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(4);
    while !events().contains("exit False") {
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    query();
    assert_eq!(events().matches("initialize ").count(), 2);
}

#[test]
fn mixed_watcher_releases_only_the_expired_language() {
    let d = fixture();
    let root = d.path();
    fs::write(
        root.join("server.toml"),
        "analysis.rust.mode='dynamic'\nrust-lsp.enabled=true\nanalysis.python.mode='dynamic'\npython-lsp.enabled=true\nrust=['python3','peer.py']\npython=['python3','peer.py']\n[idle_timeout]\npython=1",
    )
    .unwrap();
    let status =
        || serde_json::from_str::<serde_json::Value>(&run(root, &["status", "--json"])).unwrap();
    run(root, &["start"]);
    let initial = status();
    assert_eq!(
        initial["idle_timeout"],
        serde_json::json!({"rust":1800,"python":1})
    );
    assert_eq!(initial["servers"]["python"], "ready");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        let current = status();
        assert_eq!(current["servers"]["rust"], "ready", "{current}");
        if current["servers"]["python"] == "idle" {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "{current}");
        std::thread::sleep(std::time::Duration::from_millis(30));
    }
    run(root, &["stop", "--all"]);
}

#[test]
fn swift_layer_reuses_verified_calls_and_invalidates_on_edit() {
    let d = fixture();
    let p = d.path();
    fs::remove_file(p.join("lib.rs")).unwrap();
    fs::write(p.join("Package.swift"), "// fixture").unwrap();
    fs::write(
        p.join("server.toml"),
        "analysis.swift.mode='dynamic'\nswift-lsp.enabled=true\nswift=['python3','peer.py']",
    )
    .unwrap();
    let file = p.join("Demo.swift");
    fs::write(
        &file,
        "struct A {\n      func emit() {} }\nfunc send(){ a.emit() }\n",
    )
    .unwrap();
    run(p, &["index", "--lang", "swift"]);
    let events = fs::read_to_string(p.join("events")).unwrap();
    assert!(events.contains("workspace/synchronize"));
    let status = run(p, &["index", "--status", "--json"]);
    assert!(
        status.contains("\"swift\"") && status.contains("current"),
        "{status}"
    );
    let out = Command::new(env!("CARGO_BIN_EXE_codegraph"))
        .current_dir(p)
        .env("HOME", p)
        .env("TMPDIR", p)
        .args(["callers", "A.emit", "--config", "server.toml", "--json"])
        .output()
        .unwrap();
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(
        text.contains("Demo.swift:3:16") && text.contains("partial"),
        "{text}"
    );
    assert_eq!(fs::read_to_string(p.join("events")).unwrap(), events);
    fs::write(file, "struct A { func emit() {} }\n").unwrap();
    run(p, &["index", "--syntax-only"]);
    assert!(run(p, &["index", "--status", "--json"]).contains("stale"));
}

#[test]
fn swift_first_generated_package_keeps_the_snapshot() {
    let d = fixture();
    let p = d.path();
    fs::remove_file(p.join("lib.rs")).unwrap();
    fs::write(p.join("project.yml"), "name: Demo\n").unwrap();
    fs::create_dir(p.join("Sources")).unwrap();
    fs::write(
        p.join("server.toml"),
        format!(
            "analysis.swift.mode='dynamic'\nswift-lsp.enabled=true\nswift=['python3','{}']",
            p.join("peer.py").display()
        ),
    )
    .unwrap();
    fs::write(
        p.join("Sources/Demo.swift"),
        "struct A {\n      func emit() {} }\nfunc send(){ a.emit() }\nlet a = A()\n",
    )
    .unwrap();
    run(p, &["index", "--lang", "swift"]);
    let status: serde_json::Value =
        serde_json::from_str(&run(p, &["index", "--status", "--json"])).unwrap();
    assert_eq!(status["index"], "current", "{status}");
    assert_eq!(status["languages"]["swift"]["state"], "current", "{status}");
}

#[test]
fn swift_generated_test_targets_preserve_module_and_deployment_target() {
    let d = fixture();
    let p = d.path();
    fs::remove_file(p.join("lib.rs")).unwrap();
    fs::write(p.join("project.yml"), "options:\n  deploymentTarget:\n    macOS: \"15.0\"\ntargets:\n  Desktop:\n    type: application\n    settings:\n      base:\n        PRODUCT_MODULE_NAME: Example\n  ExampleTests:\n    type: bundle.unit-test\n    sources:\n      - path: Tests/Unit\n  ExampleUI:\n    type: bundle.ui-testing\n    sources:\n      - path: Tests/UI\n").unwrap();
    for path in ["Sources", "Tests/Unit", "Tests/UI"] {
        fs::create_dir_all(p.join(path)).unwrap();
    }
    fs::write(
        p.join("server.toml"),
        format!(
            "analysis.swift.mode='dynamic'\nswift-lsp.enabled=true\nswift=['python3','{}']",
            p.join("peer.py").display()
        ),
    )
    .unwrap();
    fs::write(p.join("Sources/Demo.swift"), "struct A { func emit() {} }").unwrap();
    fs::write(
        p.join("Tests/Unit/DemoTests.swift"),
        "@testable import Example\nfunc testDemo(){ A().emit() }",
    )
    .unwrap();
    fs::write(
        p.join("Tests/UI/Window.swift"),
        "import XCTest\nfunc testWindow() {}",
    )
    .unwrap();
    run(p, &["index", "--lang", "swift"]);
    let pkg = fs::read_dir(p.join(".codegraph/swift"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let manifest = fs::read_to_string(pkg.join("Package.swift")).unwrap();
    assert!(
        manifest.contains("executableTarget(name: \"Example\""),
        "{manifest}"
    );
    assert_eq!(manifest.matches(".testTarget(").count(), 2);
    assert!(manifest.contains(".macOS(\"15.0\")"));
    for path in ["Tests/Unit", "Tests/UI"] {
        assert!(manifest.contains(path));
        assert_eq!(
            pkg.join(path).canonicalize().unwrap(),
            p.join(path).canonicalize().unwrap()
        );
    }
}

#[test]
fn swift_trivia_reuses_layer_and_moves_both_call_endpoints() {
    let d = fixture();
    let root = d.path();
    fs::remove_file(root.join("lib.rs")).unwrap();
    fs::write(root.join("Package.swift"), "// fixture").unwrap();
    fs::write(
        root.join("server.toml"),
        "analysis.swift.mode='dynamic'\nswift-lsp.enabled=true\nswift=['python3','peer.py']",
    )
    .unwrap();
    let source = root.join("Demo.swift");
    let initial = "struct A {\n      func emit() {} }\nfunc send(){ a.emit() }\nlet a = A()\n";
    fs::write(&source, initial).unwrap();
    let index = || run(root, &["index", "--lang", "swift"]);
    let events = || fs::read_to_string(root.join("events")).unwrap();
    index();
    let baseline = events();
    for content in [format!("{initial}\n// trailing\n"),format!("// header\n{initial}"),"// header\nstruct A {\n    func emit() {} }\n\nfunc send(){   a.emit() } // note\nlet a = A()\n".to_owned()] {
        fs::write(&source,content).unwrap();
        index();
        assert_eq!(events(),baseline);
    }
    let def = run(root, &["def", "Demo.swift:5:18", "--json"]);
    assert!(def.contains("Demo.swift:3:10"), "{def}");
    for mode in ["callers", "refs"] {
        let output = Command::new(env!("CARGO_BIN_EXE_codegraph"))
            .current_dir(root)
            .env("HOME", root)
            .env("TMPDIR", root)
            .args([mode, "Demo.swift:3:10", "--config", "server.toml", "--json"])
            .output()
            .unwrap();
        let reply = String::from_utf8(output.stdout).unwrap();
        assert!(reply.contains("Demo.swift:5:18"), "{reply}");
    }
    assert_eq!(events(), baseline);
    fs::write(source, initial.replace("a.emit()", "A().emit()")).unwrap();
    index();
    assert_ne!(events(), baseline);
}

#[test]
fn swift_watcher_refreshes_indirect_references_and_reuses_unrelated_targets() {
    let d = fixture();
    let root = d.path();
    fs::remove_file(root.join("lib.rs")).unwrap();
    fs::write(root.join("Package.swift"), "// fixture").unwrap();
    fs::write(
        root.join("server.toml"),
        "analysis.swift.mode='dynamic'\nswift-lsp.enabled=true\nswift=['python3','peer.py']",
    )
    .unwrap();
    let peer = root.join("peer.py");
    let mock = fs::read_to_string(&peer)
        .unwrap()
        .replace(
            "'referencesProvider':True",
            "'referencesProvider':True,'textDocumentSync':2",
        )
        .replace(
            "if m=='textDocument/references' and p['position']['line']==1:r=[loc(2,15)]",
            r#"if m=='textDocument/references':
  row=p['position']['line']
  if row==0:
   r=[loc(2,14)]
   if 'let x = target' in open('Demo.swift').read(): r.append(loc(3,21))
  if row==1:r=[loc(2,24)]"#,
        );
    fs::write(peer, mock).unwrap();
    let result=Command::new("python3").current_dir(root).env("HOME",root).env("TMPDIR",root)
        .args(["-c", r#"
import sys, subprocess, select, json, signal
from pathlib import Path
source = Path('Demo.swift')
before = 'func target() {}\nfunc spare() {}\nfunc keep() { target(); spare() }\nfunc use() { }\n'
source.write_text(before)
Path(".codegraph").mkdir(mode=0o700)
p = subprocess.Popen([sys.argv[1], 'start', '--foreground', '--events', '--config', 'server.toml', '--lang', 'swift'], stdout=subprocess.PIPE, bufsize=0)
def wait(event):
    while True:
        assert select.select([p.stdout], [], [], 10)[0]
        if json.loads(p.stdout.readline())['event'] == event:
            return
def refs():
    data = Path('.codegraph/cache/semantic-1-swift').read_bytes()
    return json.loads(data[8:])['references']
try:
    wait('watch.started')
    original = refs()
    assert len(original) == 2
    for text in [before.replace('use() { }','use() { let x = target; x() }'),before]:
        source.write_text(text)
        wait('index.updated')
        expected = original.copy()
        if text != before:
            expected.append([['Demo.swift',4,22],['Demo.swift',1,6],False])
        assert sorted(refs()) == sorted(expected), refs()
    events = Path('events').read_text().splitlines()
    assert sum(e.startswith('initialize ') for e in events) == 1, events
    assert sum(e.startswith('textDocument/references ') for e in events) == 4, events
    assert sum(e.startswith('textDocument/didSave ') for e in events) == 2, events
    assert sum(e.startswith('workspace/didChangeWatchedFiles ') for e in events) == 2, events
finally:
    p.send_signal(signal.SIGTERM)
    p.wait(timeout=10)
"#,env!("CARGO_BIN_EXE_codegraph")]).output().unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
}

fn set_policy(root: &Path, mode: &str) {
    fs::write(root.join("server.toml"),format!("rust-lsp.enabled=true\nrust=['python3','peer.py']\n[analysis.rust]\nmode='{mode}'\nservers=['rust-analyzer']\nsyntax='tree-sitter'")).unwrap();
}
#[test]
fn rust_queries_never_contact_a_server_in_syntax_or_indexed_mode() {
    for mode in ["syntax", "indexed"] {
        let d = fixture();
        let p = d.path();
        set_policy(p, mode);
        for phase in ["cold", "indexed"] {
            if phase == "indexed" {
                run(p, &["index"]);
            }
            let events = || fs::read(p.join("events")).unwrap_or_default();
            let before = events();
            assert_eq!(!before.is_empty(), mode == "indexed" && phase == "indexed");
            for op in [
                "def",
                "refs",
                "callers",
                "callees",
                "impact",
                "relations",
                "ipc",
            ] {
                let output = Command::new(env!("CARGO_BIN_EXE_codegraph"))
                    .current_dir(p)
                    .env("HOME", p)
                    .env("TMPDIR", p)
                    .args(["--config", "server.toml", op, "emit", "--lang", "rust"])
                    .output()
                    .unwrap();
                assert!(
                    !String::from_utf8_lossy(&output.stderr).contains("configuration"),
                    "{output:?}"
                );
                assert_eq!(events(), before, "{mode} {phase} {op}");
            }
        }
    }
}
#[test]
fn syntax_watch_updates_syntax_without_a_rust_process() {
    let d = fixture();
    let p = d.path();
    set_policy(p, "syntax");
    run(p, &["init", "--index-only", "--no-skill"]);
    run(p, &["start", "--lang", "rust", "--idle", "5"]);
    fs::write(p.join("lib.rs"), "fn fresh(){} fn entry(){fresh()}").unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while codegraph::Index::current(&p.canonicalize().unwrap()).is_err() {
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    run(p, &["stop", "--all"]);
    assert!(!p.join("events").exists());
}

#[test]
fn inherited_rust_policy_keeps_typescript_enabled() {
    use std::os::unix::fs::PermissionsExt;
    let d = fixture();
    let p = d.path();
    let global = p.join(".config/codegraph");
    let local = p.join(".codegraph");
    fs::create_dir_all(&global).unwrap();
    fs::create_dir(&local).unwrap();
    fs::set_permissions(&local, fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(
        global.join("config.toml"),
        "rust-lsp.enabled=true\nrust=['python3','peer.py']\ntypescript=['python3','ts.py']\nanalysis.typescript.mode='indexed'\njavascript-lsp.enabled=true\n[analysis.rust]\nmode='syntax'",
    )
    .unwrap();
    let file = local.join("config.toml");
    fs::write(&file, "[analysis.rust]\nservers=['rust-analyzer']").unwrap();
    fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
    fs::write(
        p.join("ts.py"),
        fs::read_to_string(p.join("peer.py"))
            .unwrap()
            .replace("'events'", "'ts-events'"),
    )
    .unwrap();
    fs::write(p.join("ui.ts"), "function render() {}").unwrap();
    let index = || {
        Command::new(env!("CARGO_BIN_EXE_codegraph"))
            .current_dir(p)
            .env("HOME", p)
            .env("TMPDIR", p)
            .arg("index")
            .output()
            .unwrap()
    };
    let result = index();
    assert!(result.status.success(), "{result:?}");
    assert!(p.join("ts-events").exists());
    assert!(!p.join("events").exists());
    fs::write(&file, "[analysis.rust]\nmode='indexed'").unwrap();
    let result = index();
    assert!(result.status.success(), "{result:?}");
    assert!(p.join("events").exists(), "{result:?}");
    fs::write(&file, "[analysis.rust]\nmode='unknown'").unwrap();
    let result = index();
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("unknown"));
}

#[test]
fn index_queries_do_not_probe_the_active_watcher() {
    let d = fixture();
    let p = d.path();
    set_policy(p, "indexed");
    run(p, &["start", "--lang", "rust", "--idle", "8"]);
    let events = || fs::read(p.join("events")).unwrap();
    let before = events();
    assert!(!before.is_empty());
    assert!(run(p, &["callers", "emit"]).contains("send"));
    let output = Command::new(env!("CARGO_BIN_EXE_codegraph"))
        .current_dir(p)
        .env("HOME", p)
        .env("TMPDIR", p)
        .args([
            "--config",
            "server.toml",
            "def",
            "unknown",
            "--lang",
            "rust",
        ])
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert_eq!(before, events());
    run(p, &["stop", "--all"]);
}

#[test]
fn static_def_and_partial_refs_use_call_coordinates() {
    let d = fixture();
    let p = d.path();
    for policy in ["syntax", "dynamic", "indexed"] {
        set_policy(p, policy);
        assert!(run(p, &["def", "lib.rs:3:16"]).contains("lib.rs:2:12"));
        assert!(run(p, &["callers", "emit"]).contains("send"));
        assert!(!p.join("events").exists());
    }
    let output = Command::new(env!("CARGO_BIN_EXE_codegraph"))
        .current_dir(p)
        .env("HOME", p)
        .env("TMPDIR", p)
        .args(["--config", "server.toml", "refs", "emit", "--json"])
        .output()
        .unwrap();
    let data: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(data["status"], "partial");
    assert_eq!(data["rows"][0]["site"], "lib.rs:3:16");
    assert!(!p.join("events").exists());
}

#[test]
fn missing_binary_uses_syntax_and_restored_profile_detects_dependency_changes() {
    use std::os::unix::fs::PermissionsExt;
    let d = fixture();
    let p = d.path();
    fs::write(
        p.join("server.toml"),
        "rust-lsp.enabled=true\nrust=['./server']\n[analysis.rust]\nmode='indexed'",
    )
    .unwrap();
    let server = p.join("server");
    fs::write(&server, "#!/bin/sh\nexec python3 peer.py\n").unwrap();
    fs::set_permissions(&server, fs::Permissions::from_mode(0o700)).unwrap();
    run(p, &["index"]);
    let before = fs::read(p.join("events")).unwrap();
    fs::rename(&server, p.join("offline")).unwrap();
    let state = || {
        serde_json::from_str::<serde_json::Value>(&run(p, &["index", "--status", "--json"]))
            .unwrap()["languages"]["rust"]["state"]
            .clone()
    };
    assert_eq!(state(), "disabled");
    assert!(run(p, &["callers", "emit"]).contains("send"));
    assert_eq!(before, fs::read(p.join("events")).unwrap());
    fs::rename(p.join("offline"), &server).unwrap();
    run(p, &["index"]);
    let before = fs::read(p.join("events")).unwrap();
    assert_eq!(state(), "current");
    assert!(run(p, &["refs", "emit"]).contains("lib.rs:3:16"));
    assert_eq!(before, fs::read(p.join("events")).unwrap());
    fs::write(
        p.join("Cargo.toml"),
        "[package]\nname='other'\nversion='1.0.0'",
    )
    .unwrap();
    assert_ne!(state(), "current");
}

#[test]
fn failed_rust_enrichment_keeps_static_graph_and_no_complete_layer() {
    for failure in [
        "raise SystemExit(1)",
        "import time;time.sleep(60)",
        "unsupported",
    ] {
        let d = fixture();
        let p = d.path();
        set_policy(p, "indexed");
        let peer = p.join("peer.py");
        let script = fs::read_to_string(&peer).unwrap();
        let broken = if failure == "unsupported" {
            script.replace("'definitionProvider':True", "'definitionProvider':False")
        } else {
            failure.to_owned()
        };
        fs::write(&peer, format!("open('starts','a').write('x')\n{broken}")).unwrap();
        run(p, &["index", "--timeout", "1"]);
        assert!(run(p, &["callers", "emit"]).contains("send"));
        assert!(run(p, &["index", "--status", "--json"]).contains("missing"));
        run(p, &["index", "--timeout", "1"]);
        assert_eq!(fs::read_to_string(p.join("starts")).unwrap(), "x");
        fs::write(&peer, script).unwrap();
        run(p, &["index"]);
        assert!(run(p, &["index", "--status", "--json"]).contains("current"));
        assert!(run(p, &["refs", "emit"]).contains("lib.rs:3:16"));
    }
}

#[test]
fn delayed_enrichment_cannot_replace_the_newer_syntax_snapshot() {
    let d = fixture();
    let p = d.path();
    set_policy(p, "indexed");
    let peer = p.join("peer.py");
    fs::write(
        &peer,
        fs::read_to_string(&peer).unwrap().replace(
            " if m=='initialized':",
            r#" if m=='textDocument/references':
  import os,time
  open("paused","w").close()
  while not os.path.exists("resume"): time.sleep(.01)
 if m=='initialized':"#,
        ),
    )
    .unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_codegraph"))
        .current_dir(p)
        .env("HOME", p)
        .env("TMPDIR", p)
        .args(["--config", "server.toml", "index", "--timeout", "6"])
        .spawn()
        .unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(4);
    while !p.join("paused").exists() {
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(run(p, &["callers", "emit"]).contains("send"));
    fs::write(p.join("lib.rs"), "fn replacement(){}").unwrap();
    run(p, &["index", "--syntax-only"]);
    assert!(run(p, &["def", "replacement"]).contains("lib.rs:1:4"));
    assert!(child.try_wait().unwrap().is_none());
    fs::write(p.join("resume"), "").unwrap();
    assert!(child.wait().unwrap().success());
    let state: serde_json::Value =
        serde_json::from_str(&run(p, &["index", "--status", "--json"])).unwrap();
    assert_eq!(state["languages"]["rust"]["state"], "missing");
}

#[test]
fn dynamic_does_not_start_a_server_to_repeat_known_ambiguity() {
    let d = fixture();
    let p = d.path();
    set_policy(p, "dynamic");
    fs::write(
        p.join("lib.rs"),
        "struct A; impl A {fn emit(&self){}}\nfn emit(){}",
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_codegraph"))
        .current_dir(p)
        .env("HOME", p)
        .env("TMPDIR", p)
        .args([
            "--config",
            "server.toml",
            "callees",
            "emit",
            "--json",
            "--idle",
            "0",
        ])
        .output()
        .unwrap();
    assert!(!p.join("events").exists(), "{output:?}");
    let response: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(response["suggestions"]["emit"].as_array().unwrap().len(), 2);
}

#[test]
fn dynamic_reuses_references_for_other_queries_and_rejects_stale_sites() {
    let d = fixture();
    let p = d.path();
    set_policy(p, "dynamic");
    let code = "struct A; struct B;\nimpl A {fn emit(&self){}}\nfn send(){go().emit()}\nimpl B {fn emit(&self){}}\n";
    fs::write(p.join("lib.rs"), code).unwrap();
    let events = || fs::read_to_string(p.join("events")).unwrap();
    let refs = || run(p, &["refs", "lib.rs:2:12", "--idle", "0"]);
    assert!(refs().contains("lib.rs:3:16"));
    let before = events();
    assert!(before.contains("textDocument/references"));
    let status: serde_json::Value =
        serde_json::from_str(&run(p, &["index", "--status", "--json", "--lang", "rust"])).unwrap();
    assert_eq!(status["languages"]["rust"]["dynamic_calls"], 1);
    assert_eq!(status["languages"]["rust"]["state"], "missing");
    assert!(refs().contains("lib.rs:3:16"));
    assert!(run(p, &["def", "lib.rs:3:16"]).contains("lib.rs:2:12"));
    assert!(run(p, &["callers", "lib.rs:2:12", "--depth", "1"]).contains("send"));
    let callers = run(p, &["callers", "A.emit", "--depth", "1"]);
    assert!(
        callers.contains("send") && callers.contains("lspgraph"),
        "{callers}"
    );
    assert_eq!(events(), before);
    fs::write(p.join("lib.rs"), format!("{code}// changed\n")).unwrap();
    refs();
    assert_eq!(events().matches("textDocument/references").count(), 2);
    run(p, &["index", "--lang", "rust"]);
    assert!(events().matches("textDocument/references").count() > 2);
}

#[test]
fn language_modes_control_indexing_and_live_reference_reuse() {
    for (lang, file, code, def, site) in [
        (
            "python",
            "app.py",
            "def emit(): pass\ndef send(): emit()\n",
            (0, 4),
            (1, 12),
        ),
        (
            "typescript",
            "app.ts",
            "function emit() {}\nfunction send() { emit() }\n",
            (0, 9),
            (1, 18),
        ),
        (
            "swift",
            "app.swift",
            "func emit() {}\nfunc send() { emit() }\n",
            (0, 5),
            (1, 14),
        ),
    ] {
        let d = fixture();
        let p = d.path();
        fs::write(p.join(file), code).unwrap();
        let peer = fs::read_to_string(p.join("peer.py"))
            .unwrap()
            .replace("loc(1,11)", &format!("loc({},{})", def.0, def.1))
            .replace("loc(2,15)", &format!("loc({},{})", site.0, site.1))
            .replace("['line']==1", "['line']==0");
        fs::write(p.join("peer.py"), peer).unwrap();
        let config = |mode: &str| {
            fs::write(
                p.join("server.toml"),
                format!("{lang}-lsp.enabled=true\n{lang}=['python3','peer.py']\n[analysis.{lang}]\nmode='{mode}'"),
            )
            .unwrap()
        };
        let events = || fs::read_to_string(p.join("events")).unwrap_or_default();
        let target = format!("{file}:1:{}", def.1 + 1);
        let expected = format!("{file}:2:{}", site.1 + 1);
        let refs = || {
            let result = Command::new(env!("CARGO_BIN_EXE_codegraph"))
                .current_dir(p)
                .env("HOME", p)
                .env("TMPDIR", p)
                .args([
                    "--config",
                    "server.toml",
                    "refs",
                    &target,
                    "--lang",
                    lang,
                    "--idle",
                    "0",
                ])
                .output()
                .unwrap();
            if lang == "swift" {
                assert_eq!(result.status.code(), Some(2), "{result:?}");
                assert!(
                    String::from_utf8_lossy(&result.stderr)
                        .contains("Swift index coverage unverified"),
                    "{result:?}"
                );
            } else {
                assert!(result.status.success(), "{result:?}");
            }
            String::from_utf8(result.stdout).unwrap()
        };
        config("syntax");
        run(p, &["index", "--lang", lang]);
        assert!(run(p, &["def", &target, "--lang", lang]).contains(&target));
        assert!(events().is_empty());
        config("dynamic");
        assert!(refs().contains(&expected), "{lang}");
        let live = events();
        assert!(live.contains("textDocument/references"));
        assert!(refs().contains(&expected));
        assert_eq!(events(), live, "{lang}");
        config("indexed");
        run(p, &["index", "--lang", lang]);
        let indexed = events();
        assert!(indexed.len() > live.len());
        assert!(refs().contains(&expected));
        assert_eq!(events(), indexed);
    }
}

#[test]
fn dynamic_discards_a_response_when_the_source_changes_in_flight() {
    let d = fixture();
    let p = d.path();
    set_policy(p, "dynamic");
    let peer=fs::read_to_string(p.join("peer.py")).unwrap().replace(" r=[]", " if m=='textDocument/references':\n  with open('lib.rs','a') as source: source.write('// edited\\n')\n r=[]");
    fs::write(p.join("peer.py"), peer).unwrap();
    use std::os::unix::fs::DirBuilderExt;
    fs::DirBuilder::new()
        .mode(0o700)
        .create(p.join(".codegraph"))
        .unwrap();
    run(p, &["refs", "lib.rs:2:12", "--idle", "0"]);
    assert!(p.join(".codegraph/cache/sources").is_file());
    assert!(
        fs::read_to_string(p.join("lib.rs"))
            .unwrap()
            .ends_with("// edited\n")
    );
    assert!(!p.join(".codegraph/cache/dynamic-1-rust").exists());
}

#[test]
fn indexed_fallback_tracks_project_watcher_per_language() {
    let d = fixture();
    let p = d.path();
    let config = "python-lsp.enabled=true\npython=['python3']\njavascript-lsp.enabled=true\ntypescript=['python3']\nrust-lsp.enabled=true\nrust=['python3','peer.py']\n[analysis.rust]\nmode='indexed'\ndynamic_fallback=true\n[analysis.python]\nmode='indexed'\ndynamic_fallback=true\n[analysis.swift]\nmode='syntax'\ndynamic_fallback=true\n[analysis.typescript]\nmode='indexed'\n";
    fs::write(p.join("server.toml"), config).unwrap();
    let check = |mode: &str| {
        let status: serde_json::Value =
            serde_json::from_str(&run(p, &["status", "--json"])).unwrap();
        let modes = &status["analysis"];
        assert_eq!(modes["rust"]["configured"], "indexed");
        assert_eq!(modes["rust"]["effective"], mode, "{status}");
        assert_eq!(modes["python"]["effective"], "dynamic");
        assert_eq!(modes["swift"]["effective"], "syntax");
        assert_eq!(modes["typescript"]["effective"], "indexed");
    };
    let refs = || run(p, &["refs", "lib.rs:2:12", "--idle", "0"]);
    let events = || fs::read_to_string(p.join("events")).unwrap();
    check("dynamic");
    assert!(refs().contains("lib.rs:3:16"));
    let first = events();
    assert!(first.contains("textDocument/references"));
    assert!(refs().contains("lib.rs:3:16"));
    assert_eq!(events(), first);
    run(p, &["start", "--lang", "rust", "--idle", "15"]);
    check("indexed");
    let watched = events();
    assert!(watched.len() > first.len());
    assert!(refs().contains("lib.rs:3:16"));
    // A position outside the saved layer distinguishes indexed from live fallback.
    let miss = Command::new(env!("CARGO_BIN_EXE_codegraph"))
        .current_dir(p)
        .env("HOME", p)
        .env("TMPDIR", p)
        .args(["--config", "server.toml", "def", "lib.rs:3:9"])
        .output()
        .unwrap();
    assert!(!miss.status.success(), "{miss:?}");
    assert_eq!(events(), watched);
    run(p, &["stop", "--all"]);
    check("dynamic");
    fs::write(
        p.join("lib.rs"),
        "struct A;\nimpl A {fn emit(&self){}}\nfn send(a:A){a.emit()}\n// changed\n",
    )
    .unwrap();
    assert!(refs().contains("lib.rs:3:16"));
    assert_eq!(
        events().matches("textDocument/references").count(),
        watched.matches("textDocument/references").count() + 1
    );
    assert!(run(p, &["status"]).contains("rust · configured indexed · effective dynamic"));
    assert_eq!(fs::read_to_string(p.join("server.toml")).unwrap(), config);
}

#[test]
fn fallback_only_applies_to_explicitly_enabled_indexed_languages() {
    let d = fixture();
    let p = d.path();
    for lang in ["rust", "python", "swift", "typescript"] {
        for (mode, enabled, expected) in [
            ("indexed", true, "dynamic"),
            ("indexed", false, "indexed"),
            ("syntax", true, "syntax"),
            ("dynamic", false, "dynamic"),
        ] {
            fs::write(
                p.join("server.toml"),
                format!("{lang}-lsp.enabled=true\n{lang}=['python3']\n[analysis.{lang}]\nmode='{mode}'\ndynamic_fallback={enabled}"),
            )
            .unwrap();
            let status: serde_json::Value =
                serde_json::from_str(&run(p, &["status", "--json"])).unwrap();
            assert_eq!(status["analysis"][lang]["effective"], expected);
        }
    }
    assert!(!p.join("events").exists());
}

#[test]
fn mixed_watcher_keeps_idle_languages_indexed_until_stop() {
    let d = fixture();
    let p = d.path();
    fs::write(p.join("app.ts"), "function greet() {}").unwrap();
    fs::write(p.join("Package.swift"), "// fixture").unwrap();
    fs::write(p.join("App.swift"), "func greet() {}").unwrap();
    let languages = ["rust", "python", "typescript", "swift"];
    let mut config = String::new();
    for lang in languages {
        config.push_str(&format!(
            "{lang}-lsp.enabled=true\n{lang}=['python3','peer.py']\n"
        ));
    }
    config.push_str("[idle_timeout]\npython=1\nrust=15\n");
    for lang in languages {
        config.push_str(&format!(
            "[analysis.{lang}]\nmode='indexed'\ndynamic_fallback=true\n"
        ));
    }
    fs::write(p.join("server.toml"), config).unwrap();
    let check = |mode: &str| {
        let status: serde_json::Value =
            serde_json::from_str(&run(p, &["status", "--json"])).unwrap();
        for lang in languages {
            assert_eq!(status["analysis"][lang]["effective"], mode, "{status}");
        }
        status
    };
    check("dynamic");
    run(p, &["start"]);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while check("indexed")["servers"]["python"] != "idle" {
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(std::time::Duration::from_millis(30));
    }
    run(p, &["stop", "--all"]);
    check("dynamic");
}

#[test]
fn dynamic_refs_recover_static_sites_when_server_exits() {
    let d = fixture();
    let p = d.path();
    fs::write(
        p.join("server.toml"),
        "[rust]\nmode='dynamic'\n[rust-lsp]\nenabled=true\ncommand=['python3','-c','exit(1)']",
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_codegraph"))
        .current_dir(p)
        .env("HOME", p)
        .env("TMPDIR", p)
        .args([
            "--config",
            "server.toml",
            "refs",
            "emit",
            "--json",
            "--idle",
            "0",
        ])
        .output()
        .unwrap();
    let data: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(
        data["rows"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["site"] == "lib.rs:3:16"),
        "{data}"
    );
    assert_eq!(data["status"], "partial");
}

#[test]
fn dart_index_probes_calls_and_dynamic_reuses_live_references() {
    for mode in ["indexed", "dynamic"] {
        let d = fixture();
        let p = d.path();
        fs::write(
            p.join("server.toml"),
            format!(
                "[dart]\nmode='{mode}'\n[dart-lsp]\nenabled=true\ncommand=['python3','peer.py']"
            ),
        )
        .unwrap();
        fs::write(p.join("pubspec.yaml"), "name: demo\n").unwrap();
        fs::write(
            p.join("main.dart"),
            "class A {\n      void emit(){} }\nvoid send(){ x.emit(); }\n",
        )
        .unwrap();
        let query = |op: &str| run(p, &[op, "main.dart:2:12", "--lang", "dart", "--idle", "0"]);
        if mode == "indexed" {
            run(p, &["index", "--lang", "dart"]);
            let events = fs::read_to_string(p.join("events")).unwrap();
            assert!(
                events.contains("textDocument/definition")
                    && !events.contains("textDocument/references")
            );
            assert!(query("callers").contains("send"));
            let refs = Command::new(env!("CARGO_BIN_EXE_codegraph"))
                .current_dir(p)
                .env("HOME", p)
                .env("TMPDIR", p)
                .args([
                    "--config",
                    "server.toml",
                    "refs",
                    "main.dart:2:12",
                    "--lang",
                    "dart",
                    "--json",
                ])
                .output()
                .unwrap();
            let data: serde_json::Value = serde_json::from_slice(&refs.stdout).unwrap();
            assert_eq!(data["status"], "partial");
            assert_eq!(data["rows"][0]["site"], "main.dart:3:16");
            assert_eq!(fs::read_to_string(p.join("events")).unwrap(), events);
        } else {
            assert!(query("refs").contains("main.dart:3:16"));
            let events = fs::read_to_string(p.join("events")).unwrap();
            assert!(events.contains("textDocument/references"));
            assert!(query("refs").contains("main.dart:3:16"));
            assert_eq!(fs::read_to_string(p.join("events")).unwrap(), events);
        }
    }
}

#[test]
fn shared_watcher_recovers_after_invalid_settings() {
    let d = fixture();
    let p = d.path();
    set_policy(p, "syntax");
    run(p, &["init", "--index-only", "--no-skill"]);
    run(p, &["start", "--lang", "rust", "--idle", "15"]);
    let base = p.canonicalize().unwrap();
    let file = codegraph::Index::session_dir(&base)
        .unwrap()
        .join("session-state");
    let state = || serde_json::from_slice::<serde_json::Value>(&fs::read(&file).unwrap()).unwrap();
    let pid = state()["pid"].clone();
    let wait = |failed: bool| {
        let until = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            let s = state();
            assert_eq!(s["pid"], pid);
            if s["failed"] == failed {
                return;
            }
            assert!(std::time::Instant::now() < until, "{s}");
            std::thread::sleep(std::time::Duration::from_millis(40));
        }
    };
    fs::write(p.join("server.toml"), "[rust").unwrap();
    fs::write(p.join("lib.rs"), "fn fresh(){}").unwrap();
    wait(true);
    set_policy(p, "syntax");
    wait(false);
    assert!(codegraph::Index::current(&base).is_ok());
    run(p, &["stop", "--all"]);
}

#[test]
fn watcher_publishes_policy_only_server_changes() {
    let d = fixture();
    let p = d.path();
    set_policy(p, "indexed");
    run(p, &["start", "--lang", "rust", "--idle", "15"]);
    let state =
        || serde_json::from_str::<serde_json::Value>(&run(p, &["status", "--json"])).unwrap();
    let initial = state();
    assert_eq!(initial["servers"]["rust"], "ready");
    for (mode, ready) in [("syntax", false), ("indexed", true)] {
        set_policy(p, mode);
        let until = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            let s = state();
            assert_eq!(initial["pid"], s["pid"]);
            if (s["servers"]["rust"] == "ready") == ready {
                break;
            }
            assert!(std::time::Instant::now() < until, "{s}");
            std::thread::sleep(std::time::Duration::from_millis(60));
        }
    }
    run(p, &["stop", "--all"]);
}

#[test]
fn cargo_members_share_one_server_and_independent_packages_stay_separate() {
    let d = fixture();
    let root = d.path();
    fs::remove_file(root.join("lib.rs")).unwrap();
    fs::write(
        root.join("Cargo.toml"),
        "[workspace]\nmembers=['packages/*']\nexclude=['other']\nresolver='2'",
    )
    .unwrap();
    for name in ["packages/a", "packages/b", "other"] {
        let dir = root.join(name);
        fs::create_dir_all(dir.join("src")).unwrap();
        fs::write(
            dir.join("Cargo.toml"),
            format!(
                "[package]\nname='{}'\nversion='0.1.0'",
                dir.file_name().unwrap().to_str().unwrap()
            ),
        )
        .unwrap();
        fs::write(dir.join("src/lib.rs"), "pub fn emit() {}").unwrap();
    }
    fs::write(root.join("other/src/lib.rs"), "pub struct Empty;").unwrap();
    fs::write(root.join("packages/b/src/lib.rs"), "fn use_it(){a::emit()}").unwrap();
    let peer = root.join("peer.py");
    let script = fs::read_to_string(&peer).unwrap().replace(
        "r=[loc(1,11)]",
        r#"r=[loc(0,7)];r[0]['uri']=r[0]['uri'].replace('/packages/b/', '/packages/a/')"#,
    );
    fs::write(peer, script).unwrap();
    run(root, &["index"]);
    let events = fs::read_to_string(root.join("events")).unwrap();
    assert_eq!(events.matches("initialize ").count(), 1);
    let status = run(root, &["index", "--status", "--json"]);
    let json: serde_json::Value = serde_json::from_str(&status).unwrap();
    assert_eq!(json["languages"]["rust"]["state"], "current", "{status}");
    assert_eq!(json["languages"]["rust"]["confirmed_calls"], 1, "{status}");
    assert_eq!(
        json["languages"]["rust"]["workspaces"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
}

#[test]
fn interrupted_references_resume_only_on_the_same_snapshot() {
    for changed in [false, true] {
        let d = fixture();
        let root = d.path();
        let peer = root.join("peer.py");
        let script = fs::read_to_string(&peer).unwrap().replace(
            " r=[]",
            r#" r=[]
 if m=='textDocument/references' and p['position']['line']==2:
  import os
  if not os.path.exists('retried'):
   open('retried','w').close()
   sys.exit(1)"#,
        );
        fs::write(peer, script).unwrap();
        run(root, &["index"]);
        let status = run(root, &["index", "--status", "--json"]);
        assert!(status.contains("partial"), "{status}");
        if changed {
            let source = root.join("lib.rs");
            let text = fs::read_to_string(&source).unwrap();
            fs::write(source, format!("{text}// revision\n")).unwrap();
        }
        run(root, &["index"]);
        let status = run(root, &["index", "--status", "--json"]);
        assert!(status.contains("current"), "{status}");
        let events = fs::read_to_string(root.join("events")).unwrap();
        assert_eq!(
            events.matches("textDocument/references").count(),
            if changed { 4 } else { 3 }
        );
    }
}

#[test]
fn occurrence_index_resumes_without_replaying_finished_sites() {
    let d = fixture();
    let root = d.path();
    for i in 1..256 {
        fs::write(root.join(format!("part{i}.rs")), "// empty module\n").unwrap();
    }
    let peer = root.join("peer.py");
    let script = fs::read_to_string(&peer).unwrap().replace(
        " r=[]",
        r#" r=[]
 if m=='textDocument/definition' and p['position']['line']==2:
  import os
  if not os.path.exists('retried'):
   open('retried','w').close()
   sys.exit(1)"#,
    );
    fs::write(peer, script).unwrap();
    run(root, &["index"]);
    let status = run(root, &["index", "--status", "--json"]);
    assert!(status.contains("partial"), "{status}");
    run(root, &["index"]);
    let status = run(root, &["index", "--status", "--json"]);
    let data: serde_json::Value = serde_json::from_str(&status).unwrap();
    let rust = &data["languages"]["rust"];
    assert_eq!(rust["state"], "current", "{status}");
    assert_eq!(rust["confirmed_calls"], 1, "{status}");
    assert_eq!(rust["occurrences"]["declarations"], 2);
    let events = fs::read_to_string(root.join("events")).unwrap();
    assert_eq!(
        events.matches("textDocument/definition").count() as u64,
        rust["occurrences"]["lookups"].as_u64().unwrap() + 1
    );
}

#[test]
fn recovered_source_replaces_empty_semantic_layer() {
    let d = fixture();
    let p = d.path();
    let index = || {
        let result = Command::new(env!("CARGO_BIN_EXE_codegraph"))
            .current_dir(p)
            .env("HOME", p)
            .env("TMPDIR", p)
            .env("CODEGRAPH_INDEX_INPUT_MIB", "1")
            .args(["--config", "server.toml", "index"])
            .output()
            .unwrap();
        assert!(result.status.success(), "{result:?}");
    };
    let lib = p.join("lib.rs");
    fs::write(
        &lib,
        format!(
            "{}//{}",
            fs::read_to_string(&lib).unwrap(),
            "x".repeat(610000)
        ),
    )
    .unwrap();
    fs::write(p.join("a.py"), format!("#{}", "x".repeat(610000))).unwrap();
    index();
    let references = || {
        fs::read_to_string(p.join("events"))
            .unwrap_or_default()
            .matches("textDocument/references")
            .count()
    };
    assert_eq!(references(), 0);
    fs::remove_file(p.join("a.py")).unwrap();
    index();
    assert_eq!(references(), 2);
}

#[test]
fn foreign_edit_keeps_idle_server_asleep() {
    let d = fixture();
    let p = d.path();
    fs::write(p.join("other.py"), "x=1").unwrap();
    run(p, &["init", "--index-only", "--no-skill"]);
    run(p, &["start", "--lang", "rust", "--idle", "1", "--detach"]);
    let file = codegraph::Index::session_dir(&p.canonicalize().unwrap())
        .unwrap()
        .join("session-state");
    let wait = |ready: &dyn Fn(&serde_json::Value) -> bool| {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
        loop {
            if let Ok(bytes) = fs::read(&file) {
                let s: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
                if ready(&s) {
                    return s["revision"].as_u64().unwrap();
                }
            }
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    };
    let revision = wait(&|s| s["servers"]["rust"] == "idle");
    fs::write(p.join("other.py"), "x=2").unwrap();
    wait(&|s| s["revision"].as_u64().unwrap() > revision && s["updated"] == 1);
    run(p, &["stop", "--all"]);
    let events = fs::read_to_string(p.join("events")).unwrap();
    assert_eq!(events.matches("initialize ").count(), 1, "{events}");
}

#[test]
fn empty_editor_session_indexes_first_source_and_starts_its_server() {
    let d = fixture();
    let root = d.path().join("empty");
    fs::create_dir(&root).unwrap();
    fs::write(root.join("package.json"), "{}").unwrap();
    fs::write(
        root.join("server.toml"),
        "analysis.rust.mode='dynamic'\nrust-lsp.enabled=true\nrust=['python3','../peer.py']",
    )
    .unwrap();
    let out = Command::new("python3")
        .current_dir(&root)
        .env("HOME", d.path())
        .env("TMPDIR", d.path())
        .args([
            "-c",
            r#"
import json, select, signal, subprocess, sys
from pathlib import Path
p = subprocess.Popen([sys.argv[1], 'start', '--foreground', '--events', '--config', 'server.toml'],
                     stdout=subprocess.PIPE, bufsize=0)
def event():
    assert select.select([p.stdout], [], [], 10)[0]
    row = json.loads(p.stdout.readline())
    assert row['event'] != 'command.failed', row
    return row['event']
try:
    assert event() == 'start.started'
    assert event() == 'index.completed'
    assert event() == 'watch.started'
    assert not Path('events').exists()
    Path('lib.rs').write_text('fn first() {}\n')
    assert event() == 'index.updated'
    assert 'initialize ' in Path('events').read_text()
    p.send_signal(signal.SIGTERM)
    assert event() == 'watch.stopped'
    assert p.wait(timeout=5) == 0
finally:
    if p.poll() is None:
        p.kill()
        p.wait()
"#,
            env!("CARGO_BIN_EXE_codegraph"),
        ])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
}

#[cfg(all(feature = "python", feature = "typescript", feature = "rust"))]
#[test]
fn parallel_servers_validate_the_same_native_snapshot() {
    use std::os::unix::fs::PermissionsExt;
    let d = fixture();
    let p = d.path();
    fs::rename(p.join("peer.py"), p.join("peer")).unwrap();
    fs::write(p.join("demo.py"), "pass\n").unwrap();
    fs::write(p.join("app.ts"), "function call(){}\n").unwrap();
    fs::write(p.join("server.toml"),"analysis.rust.mode='indexed'\nrust-lsp.enabled=true\nrust=['python3','peer']\nanalysis.typescript.mode='indexed'\ntypescript-lsp.enabled=true\ntypescript=['python3','peer']\n[python]\nmode='native'\n").unwrap();
    let worker = p.join("worker");
    fs::write(&worker,r#"#!/bin/sh
cat >/dev/null
echo '{"version":3,"language":"python","workspaces":[{"files":["demo.py"],"partial":false,"definitions":[],"sites":[]}]}'
"#).unwrap();
    fs::set_permissions(&worker, fs::Permissions::from_mode(0o700)).unwrap();
    run(p, &["index", "--syntax-only"]);
    fs::write(p.join("lib.rs"), "fn changed(){}\n").unwrap();
    fs::write(p.join("app.ts"), "function edited(){}\n").unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_codegraph"))
        .current_dir(p)
        .env("TMPDIR", p)
        .env("HOME", p)
        .env("CODEGRAPH_NATIVE_PYTHON", worker)
        .args(["index", "--config", "server.toml", "--events"])
        .output()
        .unwrap();
    assert!(
        String::from_utf8_lossy(&out.stdout).contains("index.completed"),
        "{out:?}"
    );
}

#[test]
fn dart_index_excludes_value_arguments_as_call_targets() {
    use std::os::unix::fs::DirBuilderExt;
    // The test server resolves definitions to line 2, column 12.
    for (declaration, expected) in [
        ("final      emit = 1;", 0),
        ("int get    emit => 1;", 0),
        ("class      emit {}", 0),
        ("void       emit() {}", 1),
    ] {
        let d = fixture();
        let p = d.path();
        fs::DirBuilder::new()
            .mode(0o700)
            .create(p.join(".codegraph"))
            .unwrap();
        fs::write(
            p.join("server.toml"),
            "[dart]\nmode='indexed'\n[dart-lsp]\nenabled=true\ncommand=['python3','peer.py']",
        )
        .unwrap();
        fs::write(p.join("pubspec.yaml"), "name: demo\n").unwrap();
        fs::write(
            p.join("main.dart"),
            format!("// sample\n{declaration}\nvoid send(){{ use(emit); }}\n"),
        )
        .unwrap();
        run(p, &["index", "--lang", "dart", "--idle", "0"]);
        let layer = fs::read(p.join(".codegraph/cache/semantic-1-dart")).unwrap();
        let data: serde_json::Value = serde_json::from_slice(&layer[8..]).unwrap();
        assert_eq!(
            data["calls"].as_array().unwrap().len(),
            expected,
            "{declaration}: {data}"
        );
    }
}

#[test]
fn dart_index_keeps_explicit_constructor_arguments() {
    use std::os::unix::fs::DirBuilderExt;
    let dir = fixture();
    let p = dir.path();
    fs::DirBuilder::new()
        .mode(0o700)
        .create(p.join(".codegraph"))
        .unwrap();
    fs::write(
        p.join("server.toml"),
        "[dart]\nmode='indexed'\n[dart-lsp]\nenabled=true\ncommand=['python3','peer.py']",
    )
    .unwrap();
    fs::write(p.join("pubspec.yaml"), "name: demo\n").unwrap();
    fs::write(
        p.join("main.dart"),
        "// sample\nclass      Emit {}\nvoid send(){ use(Emit.new, Emit); }\n",
    )
    .unwrap();
    run(p, &["index", "--lang", "dart", "--idle", "0"]);
    let layer = fs::read(p.join(".codegraph/cache/semantic-1-dart")).unwrap();
    let data: serde_json::Value = serde_json::from_slice(&layer[8..]).unwrap();
    assert_eq!(
        data["calls"],
        serde_json::json!([[["main.dart", 3, 23], ["main.dart", 2, 12]]])
    );
}

#[test]
fn review_regression_dynamic_dart_value_references_are_not_callbacks() {
    let d = fixture();
    let p = d.path();
    fs::write(
        p.join("server.toml"),
        "[dart]\nmode='dynamic'\n[dart-lsp]\nenabled=true\ncommand=['python3','peer.py']",
    )
    .unwrap();
    fs::write(p.join("pubspec.yaml"), "name: demo\n").unwrap();
    fs::write(
        p.join("main.dart"),
        "void use(int i){}\nfinal int  emit=1;\nvoid send(){use(emit);}\n",
    )
    .unwrap();
    let query = |op: &str, target: &str| {
        run(
            p,
            &[
                op,
                target,
                "--lang",
                "dart",
                "--idle",
                "0",
                "--include-possible",
                "--json",
            ],
        )
    };
    let def = query("def", "main.dart:3:17");
    assert!(def.contains("main.dart:2:12"), "{def}");
    let calls = query("callees", "send");
    assert!(
        calls.contains("use") && !calls.contains("callback"),
        "{calls}"
    );
}
