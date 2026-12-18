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
        .args(["--config", "config.toml", "--root", ".", "--json"]);
    (dir, cmd)
}
fn check_exit(dir: &TempDir) {
    let starts = fs::read_to_string(dir.path().join("starts")).unwrap();
    let pid = starts.trim().parse::<i32>().unwrap();
    let end = Instant::now() + Duration::from_secs(2);
    // SAFETY: signal zero probes existence without sending a signal.
    while unsafe { libc::kill(pid, 0) } == 0 {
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
