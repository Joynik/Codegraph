use std::{
    fs,
    os::unix::fs::{PermissionsExt, symlink},
    process::Command,
};

#[test]
fn logs_are_opt_in_private_redacted_and_project_scoped() {
    let d = tempfile::tempdir().unwrap();
    let home = d.path();
    let global = home.join(".config/codegraph");
    fs::create_dir_all(&global).unwrap();
    let file = global.join("config.toml");
    let project = home.join("private-project-name");
    fs::create_dir(&project).unwrap();
    let log = project.join(".codegraph/logs/errors.jsonl");
    let fail = || {
        let out = Command::new(env!("CARGO_BIN_EXE_codegraph"))
            .current_dir(home)
            .env("HOME", home)
            .args([
                "impact",
                "secretSymbol",
                "--root",
                "private-project-name",
                "--json",
                "--no-index",
            ])
            .output()
            .unwrap();
        assert!(!out.status.success());
        (out.stdout, out.stderr)
    };
    let normal = fail();
    assert!(!log.exists());
    fs::write(&file, "[logging]\nenabled=true").unwrap();
    assert_eq!(fail(), normal);
    let first = fs::read_to_string(&log).unwrap();
    assert!(
        !first.contains("secretSymbol")
            && !first.contains("private-project-name")
            && !first.contains(home.to_str().unwrap())
    );
    let event: serde_json::Value = serde_json::from_str(&first).unwrap();
    assert_eq!(event["stage"], "routing");
    assert_eq!(event["kind"], "source_not_found");
    assert!(event["timestamp_ms"].is_number());
    assert_eq!(log.metadata().unwrap().permissions().mode() & 0o777, 0o600);
    fs::write(&file, "[logging]\nenabled=false").unwrap();
    assert_eq!(fail(), normal);
    assert_eq!(fs::read_to_string(&log).unwrap(), first);
    assert!(!global.join("logs").exists());
    fs::write(&file, "[logging]\nenabled=true").unwrap();
    let saved = log.with_extension("saved");
    fs::rename(&log, &saved).unwrap();
    symlink(&saved, &log).unwrap();
    assert_eq!(fail(), normal);
    assert_eq!(fs::read_to_string(&saved).unwrap(), first);
}

#[test]
fn project_settings_cannot_redirect_logging() {
    let d = tempfile::tempdir().unwrap();
    let home = d.path();
    let state = home.join(".codegraph");
    fs::create_dir(&state).unwrap();
    fs::set_permissions(&state, fs::Permissions::from_mode(0o700)).unwrap();
    let local = state.join("config.toml");
    fs::write(&local, "[logging]\nenabled=true\ndirectory='~/hijacked'").unwrap();
    fs::set_permissions(&local, fs::Permissions::from_mode(0o600)).unwrap();
    fs::write(home.join("file.py"), "def hello(): pass").unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_codegraph"))
        .current_dir(home)
        .env("HOME", home)
        .args(["def", "hello", "--no-index"])
        .output()
        .unwrap();
    assert!(!out.status.success() && String::from_utf8_lossy(&out.stderr).contains("logging"));
    assert!(!home.join("hijacked").exists());
}

#[test]
fn rotate_private_logs_without_changing_exit_status() {
    let d = tempfile::tempdir().unwrap();
    let home = d.path();
    let global = home.join(".config/codegraph");
    let logs = home.join(".codegraph/logs");
    fs::create_dir_all(&global).unwrap();
    fs::create_dir_all(&logs).unwrap();
    fs::set_permissions(&logs, fs::Permissions::from_mode(0o700)).unwrap();
    fs::set_permissions(home.join(".codegraph"), fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(global.join("config.toml"), "[logging]\nenabled=true").unwrap();
    let active = logs.join("errors.jsonl");
    fs::write(&active, vec![b'x'; 1024 * 1024]).unwrap();
    fs::set_permissions(&active, fs::Permissions::from_mode(0o600)).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_codegraph"))
        .current_dir(home)
        .env("HOME", home)
        .args(["def", "unknown", "--no-index"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert_eq!(
        logs.join("errors.1.jsonl").metadata().unwrap().len(),
        1024 * 1024
    );
    assert!(fs::read_to_string(active).unwrap().contains("routing"));
}
