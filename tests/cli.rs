use std::{
    fs,
    process::Command,
    time::{Duration, Instant},
};
use tempfile::TempDir;
fn fixture(mode: &str) -> (TempDir, Command) {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("sample.py"), "😀a\n😀b\n😀c\n😀d\n").unwrap();
    fs::write(
        dir.path().join("config.toml"),
        format!(
            "python = ['python3', '{}/tests/server.py', '{mode}']",
            env!("CARGO_MANIFEST_DIR")
        ),
    )
    .unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_codegraph"));
    cmd.current_dir(dir.path())
        .env("HOME", dir.path())
        .env("TMPDIR", dir.path())
        .args(["--config", "config.toml", "--root", ".", "--json"]);
    (dir, cmd)
}
fn check_exit(dir: &TempDir) {
    let starts = fs::read_to_string(dir.path().join("starts")).unwrap();
    let pid = starts.trim().parse::<i32>().unwrap();
    let end = Instant::now() + Duration::from_secs(2);
    // SAFETY: signal zero probes existence without sending a signal.
    while unsafe { libc::kill(pid, 0) } == 0 {
        // In a container without an init reaper an exited child may keep its PID.
        // A comm field may contain spaces or parentheses, so split at the last ')'.
        #[cfg(target_os = "linux")]
        if fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|stat| {
            stat.rsplit_once(')')
                .is_some_and(|(_, tail)| tail.split_whitespace().next() == Some("Z"))
        }) {
            return;
        }
        assert!(Instant::now() < end, "descendant still running");
        std::thread::yield_now();
    }
    assert_eq!(
        std::io::Error::last_os_error().raw_os_error(),
        Some(libc::ESRCH)
    );
}
#[test]
fn shared_and_recursive_edges_expand_once() {
    let (d, mut cmd) = fixture("normal");
    let o = cmd.args(["impact", "sample.py:1:2"]).output().unwrap();
    let s = String::from_utf8(o.stdout).unwrap();
    assert!(o.status.success(), "{s}");
    assert!(s.contains("recursive") && s.contains("shared") && s.contains("sample.py:4:2"));
    assert_eq!(
        fs::read_to_string(d.path().join("calls")).unwrap(),
        "a\nb\nc\nd\n"
    );
    check_exit(&d);
}
#[test]
fn batch_reuses_server_and_preserves_targets() {
    let (d, mut cmd) = fixture("normal");
    let o = cmd
        .args(["refs", "sample.py:1:2", "sample.py:2:2"])
        .output()
        .unwrap();
    assert!(o.status.success());
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(v["rows"][1]["target"], "sample.py:2:2");
    check_exit(&d);
}
#[test]
fn truncated_result_is_explicit() {
    let (_d, mut cmd) = fixture("normal");
    let o = cmd
        .args(["callers", "sample.py:1:2", "--max-results", "1"])
        .output()
        .unwrap();
    assert_eq!(o.status.code(), Some(2));
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(v["omitted"], 2);
}
#[test]
fn timeout_kills_descendants() {
    let (d, mut cmd) = fixture("stall");
    let o = cmd
        .args(["refs", "sample.py:1:2", "--timeout", "1"])
        .output()
        .unwrap();
    assert_eq!(o.status.code(), Some(1));
    assert!(String::from_utf8(o.stdout).unwrap().contains("timeout"));
    check_exit(&d);
}
#[test]
fn unsupported_is_not_empty() {
    let (d, mut cmd) = fixture("unsupported");
    let o = cmd.args(["callers", "sample.py:1:2"]).output().unwrap();
    assert_eq!(o.status.code(), Some(2));
    assert!(String::from_utf8(o.stdout).unwrap().contains("unsupported"));
    check_exit(&d);
}
#[test]
fn cancellation_reaps_the_process_group() {
    let (d, mut cmd) = fixture("stall");
    let cli = cmd
        .args(["refs", "sample.py:1:2"])
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while fs::read_to_string(d.path().join("starts"))
        .unwrap_or_default()
        .is_empty()
    {
        assert!(Instant::now() < deadline);
        std::thread::yield_now();
    }
    // SAFETY: this is the live CLI process created by this test.
    assert_eq!(unsafe { libc::kill(cli.id() as i32, libc::SIGTERM) }, 0);
    let o = cli.wait_with_output().unwrap();
    assert!(String::from_utf8(o.stdout).unwrap().contains("cancelled"));
    check_exit(&d);
}

#[test]
fn warm_queries_share_one_server_and_expire() {
    let (d, mut cmd) = fixture("normal");
    cmd.args(["refs", "sample.py:1:2", "--idle", "1"]);
    for _ in 0..2 {
        let o = cmd.output().unwrap();
        assert!(o.status.success(), "{:?}", o);
    }
    check_exit(&d);
}

#[test]
fn mixed_positions_use_their_own_roots() {
    let (d, mut cmd) = fixture("normal");
    let sub = d.path().join("nested");
    fs::create_dir(&sub).unwrap();
    fs::write(sub.join("pyproject.toml"), "").unwrap();
    fs::write(sub.join("sample.py"), "😀a\n😀b\n😀c\n😀d\n").unwrap();
    let o = cmd
        .args(["refs", "sample.py:1:2", "nested/sample.py:2:2"])
        .output()
        .unwrap();
    assert!(o.status.success());
    assert!(sub.join("starts").exists());
    check_exit(&d);
}
#[test]
fn budget_reserves_space_for_each_root() {
    let (_d, mut cmd) = fixture("normal");
    let o = cmd
        .args([
            "callers",
            "sample.py:1:2",
            "sample.py:2:2",
            "--max-results",
            "2",
        ])
        .output()
        .unwrap();
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(v["rows"][1]["target"], "sample.py:2:2");
    assert_eq!(o.status.code(), Some(2));
}

#[test]
fn warm_query_restarts_after_source_edit() {
    let (d, mut cmd) = fixture("normal");
    cmd.args(["refs", "sample.py:1:2", "--idle", "1"]);
    assert!(cmd.output().unwrap().status.success());
    fs::write(d.path().join("sample.py"), "😀a\n😀b\n😀c\n😀edited\n").unwrap();
    let o = cmd.output().unwrap();
    assert!(String::from_utf8(o.stdout).unwrap().contains("edited"));
    assert_eq!(
        fs::read_to_string(d.path().join("starts"))
            .unwrap()
            .lines()
            .count(),
        2
    );
}

#[test]
fn closing_the_client_stops_a_blocked_warm_server() {
    let (d, mut cmd) = fixture("stall");
    let mut cli = cmd
        .args(["refs", "sample.py:1:2", "--idle", "5", "--timeout", "4"])
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while fs::read_to_string(d.path().join("starts"))
        .unwrap_or_default()
        .is_empty()
    {
        assert!(Instant::now() < deadline);
        std::thread::yield_now();
    }
    cli.kill().unwrap();
    cli.wait().unwrap();
    check_exit(&d);
}

#[test]
fn reuse_works_without_a_unix_socket_path() {
    let (d, mut cmd) = fixture("normal");
    let temp = d.path().join("private-session-directory-".repeat(5));
    fs::create_dir(&temp).unwrap();
    cmd.env("TMPDIR", &temp)
        .args(["refs", "sample.py:1:2", "--idle", "1"]);
    for _ in 0..2 {
        let o = cmd.output().unwrap();
        assert!(o.status.success(), "{o:?}");
        assert!(
            o.stderr.is_empty(),
            "{}",
            String::from_utf8_lossy(&o.stderr)
        );
    }
    check_exit(&d);
    assert_eq!(
        fs::read_to_string(d.path().join("starts"))
            .unwrap()
            .lines()
            .count(),
        1
    );
}

#[test]
fn codex_temporary_path_changes_do_not_split_sessions() {
    let (d, mut cmd) = fixture("normal");
    cmd.args(["refs", "sample.py:1:2", "--idle", "1"]);
    let path = std::env::var_os("PATH").unwrap();
    for name in ["codex-arg0one", "codex-arg0two"] {
        let prefix = d.path().join(".codex/tmp/arg0-macos").join(name);
        fs::create_dir_all(&prefix).unwrap();
        cmd.env(
            "PATH",
            std::env::join_paths(std::iter::once(prefix).chain(std::env::split_paths(&path)))
                .unwrap(),
        );
        let o = cmd.output().unwrap();
        assert!(o.status.success(), "{o:?}");
    }
    assert_eq!(
        fs::read_to_string(d.path().join("starts"))
            .unwrap()
            .lines()
            .count(),
        1
    );
    check_exit(&d);
}

#[test]
fn concurrent_clients_receive_distinct_responses() {
    let (d, mut cmd) = fixture("normal");
    cmd.args(["refs", "--idle", "1"])
        .stdout(std::process::Stdio::piped());
    let mut clients = Vec::new();
    for line in 1..=3 {
        let target = format!("sample.py:{line}:2");
        let mut client = Command::new(cmd.get_program());
        client
            .args(cmd.get_args())
            .arg(&target)
            .current_dir(d.path())
            .env("HOME", d.path())
            .env("TMPDIR", d.path())
            .stdout(std::process::Stdio::piped());
        clients.push((target, client.spawn().unwrap()));
    }
    for (target, client) in clients {
        let o = client.wait_with_output().unwrap();
        assert!(o.status.success(), "{o:?}");
        let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
        assert_eq!(v["rows"][0]["target"], target);
    }
    check_exit(&d);
}

#[test]
fn context_merges_overlaps_and_clamps_unicode_file_edges() {
    let (_d, mut cmd) = fixture("normal");
    let o = cmd
        .args(["callers", "sample.py:1:2", "--context", "1"])
        .output()
        .unwrap();
    assert!(o.status.success(), "{o:?}");
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(
        v["context"]["sample.py"],
        serde_json::json!({"1":"😀a","2":"😀b","3":"😀c","4":"😀d"})
    );
}

#[test]
fn json_budget_keeps_complete_rows_and_valid_json() {
    let (_d, mut cmd) = fixture("normal");
    let o = cmd
        .args([
            "callers",
            "sample.py:1:2",
            "--context",
            "2",
            "--max-tokens",
            "100",
        ])
        .output()
        .unwrap();
    assert_eq!(o.status.code(), Some(2));
    assert!(o.stdout.len() <= 300);
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    let n = v["rows"].as_array().unwrap().len();
    assert!(n > 0);
    assert_eq!(n + v["omitted"].as_u64().unwrap() as usize, 5);
}

#[test]
fn budget_discards_context_before_relations() {
    let (d, mut cmd) = fixture("normal");
    fs::write(
        d.path().join("sample.py"),
        format!("😀a\n😀b\n😀{}\n😀d\n", "c".repeat(1000)),
    )
    .unwrap();
    let o = cmd
        .args([
            "refs",
            "sample.py:1:2",
            "--context",
            "1",
            "--max-tokens",
            "128",
        ])
        .output()
        .unwrap();
    assert_eq!(o.status.code(), Some(2));
    assert!(o.stdout.len() <= 384);
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(v["rows"][0]["site"], "sample.py:4:2");
    assert_eq!(v["omitted"], 0);
    assert_eq!(v["omitted_context_lines"], 1);
}

#[test]
fn text_budget_preserves_complete_unicode_sites() {
    let (d, _) = fixture("normal");
    let o = Command::new(env!("CARGO_BIN_EXE_codegraph"))
        .current_dir(d.path())
        .env("HOME", d.path())
        .env("TMPDIR", d.path())
        .args([
            "--config",
            "config.toml",
            "--root",
            ".",
            "callers",
            "sample.py:1:2",
            "--context",
            "1",
            "--max-tokens",
            "50",
        ])
        .output()
        .unwrap();
    assert_eq!(o.status.code(), Some(2));
    assert!(o.stdout.len() <= 150);
    let s = String::from_utf8(o.stdout).unwrap();
    assert!(
        s.contains("sample.py:1:2") && s.contains("recursive") && s.contains("omitted"),
        "{s}"
    );
}

#[test]
fn warm_session_changes_context_without_restarting() {
    let (d, cmd) = fixture("normal");
    for radius in ["0", "1"] {
        let o = Command::new(cmd.get_program())
            .args(cmd.get_args())
            .current_dir(d.path())
            .env("HOME", d.path())
            .env("TMPDIR", d.path())
            .args(["refs", "sample.py:1:2", "--context", radius, "--idle", "1"])
            .output()
            .unwrap();
        assert!(o.status.success());
        let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
        if radius == "0" {
            assert!(v.get("context").is_none());
        } else {
            assert_eq!(
                v["context"]["sample.py"],
                serde_json::json!({"3":"😀c","4":"😀d"})
            );
        }
    }
    check_exit(&d);
}

#[test]
fn terminal_hangup_stops_prewarmed_session_before_idle_expiry() {
    let (dir, _) = fixture("normal");
    let output = Command::new("python3")
        .current_dir(dir.path())
        .env("HOME", dir.path())
        .env("TMPDIR", dir.path())
        .args([
            "-c",
            r#"
import os, pty, subprocess, sys
pid, master = pty.fork()
if not pid:
    result = subprocess.run([sys.argv[1], 'start', '--config', 'config.toml', '--idle', '30'])
    if result.returncode:
        os._exit(2)
    print('initialized', flush=True)
    os.read(0, 1)
    os._exit(3)
try:
    data = b''
    while b'initialized' not in data:
        chunk = os.read(master, 4096)
        if not chunk:
            raise RuntimeError(data)
        data += chunk
finally:
    os.close(master)
    os.waitpid(pid, 0)
"#,
            env!("CARGO_BIN_EXE_codegraph"),
        ])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    check_exit(&dir);
}

#[test]
fn detached_hook_can_exit_before_the_first_query() {
    let (dir, mut query) = fixture("normal");
    let result = Command::new(env!("CARGO_BIN_EXE_codegraph"))
        .current_dir(dir.path())
        .env("HOME", dir.path())
        .env("TMPDIR", dir.path())
        .args([
            "start",
            "--detach",
            "--config",
            "config.toml",
            "--idle",
            "1",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&result.stdout).unwrap()["requested"],
        true
    );
    let deadline = Instant::now() + Duration::from_secs(3);
    while !dir.path().join("starts").is_file() {
        assert!(Instant::now() < deadline);
        std::thread::yield_now();
    }
    let reply = query
        .env("TMPDIR", dir.path())
        .args(["refs", "sample.py:1:2", "--idle", "1"])
        .output()
        .unwrap();
    assert!(reply.status.success(), "{reply:?}");
    assert_eq!(
        fs::read_to_string(dir.path().join("starts"))
            .unwrap()
            .lines()
            .count(),
        1
    );
    check_exit(&dir);
}

#[test]
fn named_session_reuses_only_matching_scope_and_reports_timings_on_stderr() {
    let (dir, mut cmd) = fixture("normal");
    cmd.env("TMPDIR", dir.path())
        .env("CODEGRAPH_SESSION", "alpha")
        .env("CODEX_THREAD_ID", "first")
        .args(["start", "--no-index", "--idle", "2"]);
    let start = cmd.output().unwrap();
    assert!(start.status.success(), "{start:?}");
    for (scope, expected) in [("alpha", "reused"), ("beta", "started")] {
        let out = Command::new(env!("CARGO_BIN_EXE_codegraph"))
            .current_dir(dir.path())
            .env("HOME", dir.path())
            .env("TMPDIR", dir.path())
            .env("CODEGRAPH_SESSION", scope)
            .env("CODEX_THREAD_ID", "second")
            .args([
                "refs",
                "sample.py:1:2",
                "--config",
                "config.toml",
                "--no-index",
                "--json",
                "--idle",
                "2",
                "--timings",
            ])
            .output()
            .unwrap();
        let log = String::from_utf8_lossy(&out.stderr);
        assert!(
            out.status.success() && log.contains(expected) && log.contains("total_ms="),
            "{out:?}"
        );
        assert!(
            serde_json::from_slice::<serde_json::Value>(&out.stdout).unwrap()["rows"].is_array()
        );
    }
    assert_eq!(
        fs::read_to_string(dir.path().join("starts"))
            .unwrap()
            .lines()
            .count(),
        2
    );
}

#[test]
fn start_initializes_languages_concurrently_and_preserves_output_order() {
    let (dir, mut cmd) = fixture("normal");
    fs::write(dir.path().join("other.ts"), "function save(){}").unwrap();
    fs::write(
        dir.path().join("config.toml"),
        "python=['python3','pair.py','py','ts']\ntypescript=['python3','pair.py','ts','py']",
    )
    .unwrap();
    fs::write(
        dir.path().join("pair.py"),
        r#"import sys,time,json,pathlib
inp=sys.stdin.buffer
while h:=inp.readline():
    n=int(h.split(b':')[1]);inp.readline()
    req=json.loads(inp.read(n))
    if 'id' not in req: continue
    pathlib.Path(sys.argv[1]).touch()
    deadline=time.monotonic()+3
    while not pathlib.Path(sys.argv[2]).exists():
        if time.monotonic()>deadline: sys.exit(1)
        time.sleep(.01)
    msg=json.dumps(dict(jsonrpc="2.0",id=req['id'],result=dict(capabilities={}))).encode()
    sys.stdout.buffer.write(f"Content-Length: {len(msg)}\r\n\r\n".encode()+msg)
    sys.stdout.buffer.flush()
"#,
    )
    .unwrap();
    let o = cmd
        .env("TMPDIR", dir.path())
        .args(["start", "--no-index", "--idle", "1"])
        .output()
        .unwrap();
    assert!(o.status.success(), "{o:?}");
    let v: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(v[0]["lang"], "python");
    assert_eq!(v[1]["lang"], "typescript");
}

#[test]
fn missing_language_server_does_not_hide_other_ready_workspaces() {
    let (dir, mut cmd) = fixture("normal");
    fs::write(dir.path().join("view.ts"), "function show() {}").unwrap();
    let config = dir.path().join("config.toml");
    let settings = fs::read_to_string(&config).unwrap();
    fs::write(
        config,
        format!("{settings}\ntypescript=['./missing-server']"),
    )
    .unwrap();
    let out = cmd
        .env("TMPDIR", dir.path())
        .args(["start", "--idle", "1", "--no-index"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    let rows: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(rows[0]["lang"], "python");
    assert_eq!(rows[0]["ready"], true);
    assert_eq!(rows[1]["lang"], "typescript");
    assert!(
        rows[1]["error"]
            .as_str()
            .unwrap()
            .contains("missing-server")
    );
}

#[test]
fn early_server_stays_available_until_mixed_start_returns() {
    let (dir, mut start) = fixture("normal");
    fs::write(dir.path().join("app.ts"), "function show() {}").unwrap();
    let config = dir.path().join("config.toml");
    let settings = fs::read_to_string(&config).unwrap();
    fs::write(
        config,
        format!("{settings}\ntypescript=['python3','slow.py']"),
    )
    .unwrap();
    // Simulate language initialization that takes longer than another server's idle budget.
    fs::write(
        dir.path().join("slow.py"),
        r#"import json,pathlib,sys,time
stream=sys.stdin.buffer
n=int(stream.readline().split(b':')[1])
stream.readline()
request=json.loads(stream.read(n))
deadline=time.monotonic()+3
while not pathlib.Path('starts').exists():
    if time.monotonic()>deadline: sys.exit(1)
    time.sleep(.01)
time.sleep(1.5)
body=json.dumps(dict(jsonrpc="2.0",id=request['id'],result=dict(capabilities={}))).encode()
sys.stdout.buffer.write(f"Content-Length: {len(body)}\r\n\r\n".encode()+body)
sys.stdout.buffer.flush()
stream.read()
"#,
    )
    .unwrap();
    let o = start
        .env("TMPDIR", dir.path())
        .args(["start", "--idle", "1", "--no-index"])
        .output()
        .unwrap();
    assert!(o.status.success(), "{o:?}");
    let query = Command::new(env!("CARGO_BIN_EXE_codegraph"))
        .current_dir(dir.path())
        .env("HOME", dir.path())
        .env("TMPDIR", dir.path())
        .args([
            "refs",
            "sample.py:1:2",
            "--config",
            "config.toml",
            "--no-index",
            "--idle",
            "1",
            "--timings",
        ])
        .output()
        .unwrap();
    assert!(query.status.success(), "{query:?}");
    assert!(
        String::from_utf8_lossy(&query.stderr).contains("server=reused"),
        "{query:?}"
    );
    assert_eq!(
        fs::read_to_string(dir.path().join("starts"))
            .unwrap()
            .lines()
            .count(),
        1
    );
}

#[test]
fn changed_pythonpath_never_reuses_an_old_server() {
    let (dir, mut cmd) = fixture("normal");
    cmd.args(["callers", "sample.py:1:2", "--idle", "2", "--no-index"]);
    for path in ["alpha", "beta"] {
        let output = cmd.env("PYTHONPATH", path).output().unwrap();
        assert!(output.status.success(), "{output:?}");
    }
    assert_eq!(
        fs::read_to_string(dir.path().join("starts"))
            .unwrap()
            .lines()
            .count(),
        2
    );
}

#[test]
fn idle_server_receives_configuration_and_documents_are_evicted() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("config.toml"), "python=['python3','.peer.py']").unwrap();
    fs::write(
        root.join(".peer.py"),
        r#"import json,sys,pathlib
def send(msg):
    body=json.dumps(dict(jsonrpc='2.0',**msg)).encode()
    sys.stdout.buffer.write(f'Content-Length: {len(body)}\r\n\r\n'.encode()+body)
    sys.stdout.buffer.flush()
stream=sys.stdin.buffer
while line:=stream.readline():
    n=int(line.split(b':')[1])
    stream.readline()
    msg=json.loads(stream.read(n))
    method=msg.get('method')
    if method=='initialize':
        send(dict(id=msg['id'],result={'capabilities':{}}))
    elif method=='initialized':
        send(dict(id='cfg',method='workspace/configuration',params={'items':[{}]}))
    elif msg.get('id')=='cfg' and msg.get('result')==[None]:
        pathlib.Path('configured').touch()
    elif method=='textDocument/didClose':
        pathlib.Path('closed').touch()
    elif method=='textDocument/definition':
        send(dict(id=msg['id'],result=None))
"#,
    )
    .unwrap();
    let mut targets = Vec::new();
    for i in 0..12 {
        fs::write(
            root.join(format!("doc{i}.py")),
            format!("v=0\n#{}", "x".repeat(1024 * 1024)),
        )
        .unwrap();
        targets.push(format!("doc{i}.py:1:1"));
    }
    let run = |mode: &str, targets: &[String]| {
        let out = Command::new(env!("CARGO_BIN_EXE_codegraph"))
            .current_dir(root)
            .env("HOME", root)
            .env("TMPDIR", root)
            .args([mode, "--idle", "5", "--config", "config.toml", "--no-index"])
            .args(targets)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
    };
    run("start", &[]);
    let end = Instant::now() + Duration::from_secs(2);
    while !root.join("configured").exists() && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(10));
    }
    let configured = root.join("configured").exists();
    run("def", &targets);
    assert!(
        configured && root.join("closed").exists(),
        "idle reply={configured}, didClose={}",
        root.join("closed").exists()
    );
}

#[test]
fn worker_accepts_complete_setup_while_another_writer_is_open() {
    use std::io::{BufRead, BufReader, Write};
    use std::process::Stdio;
    let dir = tempfile::tempdir().unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_codegraph"))
        .arg("--session-worker")
        .env("HOME", dir.path())
        .env("TMPDIR", dir.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut writer = child.stdin.take().unwrap();
    let input = serde_json::json!([{"root":dir.path(),"lang":"python","cmd":["ty","server"],"idle":1,"terminal":null},null]);
    writeln!(writer, "{input}").unwrap();
    let (send, recv) = std::sync::mpsc::channel();
    let stdout = child.stdout.take().unwrap();
    let reader = std::thread::spawn(move || {
        let mut line = String::new();
        BufReader::new(stdout).read_line(&mut line).unwrap();
        let _ = send.send(line);
    });
    let ready = recv.recv_timeout(Duration::from_secs(2));
    drop(writer);
    let _ = child.kill();
    child.wait().unwrap();
    reader.join().unwrap();
    assert_eq!(ready.unwrap().trim(), "ready");
}

#[test]
fn enrichment_timeout_releases_server_before_idle_deadline() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    fs::write(p.join("a.py"), "def leaf(): pass\ndef parent(): leaf()\n").unwrap();
    fs::write(p.join("config.toml"), "python=['python3','peer.txt']").unwrap();
    let peer = include_str!("sync_peer.py").replace(
        "    if method == \"initialize\":",
        r#"    if method == "textDocument/prepareCallHierarchy":
        import os,time
        Path("starts").write_text(str(os.getpid()))
        time.sleep(10)
    if method == "initialize":"#,
    );
    fs::write(p.join("peer.txt"), peer).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_codegraph"))
        .current_dir(p)
        .env("TMPDIR", p)
        .env("HOME", p)
        .args([
            "start",
            "--lang",
            "python",
            "--enrich",
            "a.py:1:5",
            "--config",
            "config.toml",
            "--rpc-timeout",
            "1",
            "--idle",
            "6",
        ])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let until = Instant::now() + Duration::from_secs(4);
    while !p.join("starts").exists() {
        assert!(
            Instant::now() < until,
            "{:?}",
            fs::read_to_string(p.join("events"))
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    check_exit(&d);
}
