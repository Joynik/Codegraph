use std::{fs, process::Command};

fn cli(root: &std::path::Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_codegraph"));
    cmd.current_dir(root).env("TMPDIR", root).env("HOME", root);
    cmd
}

#[test]
fn help_and_version_work_without_project_files() {
    let dir = tempfile::tempdir().unwrap();
    for (args, needle) in [
        (vec![], "init"),
        (vec!["-h"], "--max-tokens"),
        (vec!["-V"], env!("CARGO_PKG_VERSION")),
    ] {
        let out = cli(dir.path()).args(args).output().unwrap();
        assert!(
            out.status.success() && String::from_utf8_lossy(&out.stdout).contains(needle),
            "{out:?}"
        );
    }
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
}

#[test]
fn init_creates_private_persistent_state_and_preserves_overrides() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("app.py"), "def hello(): pass").unwrap();
    let init = || {
        let out = cli(root)
            .args(["init", "--index-only", "--json"])
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        assert!(
            serde_json::from_slice::<serde_json::Value>(&out.stdout).unwrap()["ready"]
                .as_bool()
                .unwrap()
        );
    };
    init();
    assert!(root.join(".codegraph/cache/sources").is_file());
    for path in [".config/codegraph/servers.toml", ".codegraph/servers.toml"] {
        assert!(root.join(path).is_file());
        fs::write(root.join(path), "prefer_project_tsc = false").unwrap();
    }
    init();
    for path in [".config/codegraph/servers.toml", ".codegraph/servers.toml"] {
        assert_eq!(
            fs::read_to_string(root.join(path)).unwrap(),
            "prefer_project_tsc = false"
        );
    }
}

#[test]
fn init_refuses_redirected_state() {
    let dir = tempfile::tempdir().unwrap();
    let other = tempfile::tempdir().unwrap();
    std::os::unix::fs::symlink(other.path(), dir.path().join(".codegraph")).unwrap();
    let out = cli(dir.path())
        .args(["init", "--index-only"])
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert_eq!(fs::read_dir(other.path()).unwrap().count(), 0);
}

#[test]
fn init_starts_detected_server_with_local_override() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("app.py"), "def hello(): pass").unwrap();
    assert!(
        cli(root)
            .args(["init", "--index-only"])
            .output()
            .unwrap()
            .status
            .success()
    );
    fs::write(
        root.join(".config/codegraph/servers.toml"),
        "python=['./missing']",
    )
    .unwrap();
    fs::write(
        root.join(".codegraph/servers.toml"),
        format!(
            "python=['python3','{}/tests/server.py','normal']",
            env!("CARGO_MANIFEST_DIR")
        ),
    )
    .unwrap();
    let out = cli(root)
        .args(["init", "--idle", "1", "--json"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let data: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(data["lang"], "python");
    assert_eq!(data["ready"], true);
}
