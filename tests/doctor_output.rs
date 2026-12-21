use serde_json::Value;
use std::{fs, process::Command};

#[test]
fn repeated_native_failure_is_one_line_and_one_log_entry() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for n in 0..68 {
        let child = root.join(format!("private-{n}"));
        fs::create_dir(&child).unwrap();
        fs::write(child.join("pyproject.toml"), "[project]\nname='demo'").unwrap();
        fs::write(child.join("demo.py"), "pass").unwrap();
    }
    let cfg = root.join("config.toml");
    let config = "[python]\nmode='native'\n";
    fs::write(&cfg, config).unwrap();
    let run = |options: &[&str]| {
        let out = Command::new(env!("CARGO_BIN_EXE_codegraph"))
            .current_dir(root)
            .env("HOME", root)
            .env("CODEGRAPH_NATIVE_PYTHON", root.join("absent"))
            .args(["doctor", "--config", "config.toml"])
            .args(options)
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(2), "{:?}", out.stderr);
        assert!(out.stderr.is_empty());
        String::from_utf8(out.stdout).unwrap()
    };
    let log = root.join(".codegraph/logs/errors.jsonl");
    for flags in [&[][..], &["--check"][..]] {
        let text = run(flags);
        assert!(
            text.lines().count() <= 3
                && text.contains("native → syntax")
                && text.contains("--full")
                && !text.contains("private-"),
            "{}",
            text.lines().take(4).collect::<Vec<_>>().join("\n")
        );
    }
    assert!(!log.exists());
    let detail = run(&["--full"]);
    assert!(detail.contains("68 workspaces"), "{detail}");
    assert_eq!(detail.matches("Install codegraph-native-python").count(), 1);
    let raw: Value = serde_json::from_str(&run(&["--json"])).unwrap();
    assert_eq!(raw["workspaces"].as_array().unwrap().len(), 68);
    assert_eq!(
        raw["hints"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|s| s.as_str().unwrap().contains("worker"))
            .count(),
        68
    );
    fs::write(cfg, format!("{config}[logging]\nenabled=true")).unwrap();
    run(&[]);
    let events = fs::read_to_string(log).unwrap();
    assert_eq!(events.lines().count(), 1);
    assert!(events.contains("worker") && !events.contains("private-"));
}
#[test]
fn full_is_only_for_doctor_and_version_keeps_its_alias() {
    let bin = env!("CARGO_BIN_EXE_codegraph");
    let out = Command::new(bin).arg("-v").output().unwrap();
    assert!(out.status.success());
    let out = Command::new(bin)
        .args(["status", "--full"])
        .output()
        .unwrap();
    assert!(String::from_utf8_lossy(&out.stderr).contains("--full requires doctor"));
}

#[test]
fn auto_global_ignores_nested_projects_and_respects_explicit_root() {
    let d = tempfile::tempdir().unwrap();
    let home = d.path();
    let outside = home.join("outside");
    let project = outside.join("repo");
    fs::create_dir_all(project.join(".git")).unwrap();
    fs::create_dir_all(home.join(".config/codegraph")).unwrap();
    fs::write(
        home.join(".config/codegraph/config.toml"),
        "[python]\nmode='syntax'",
    )
    .unwrap();
    fs::write(home.join("Cargo.toml"), "invalid").unwrap();
    fs::write(project.join("main.py"), "pass").unwrap();
    let check = |cwd: &std::path::Path, extra: &[&str]| {
        let out = Command::new(env!("CARGO_BIN_EXE_codegraph"))
            .current_dir(cwd)
            .env("HOME", home)
            .args(["doctor", "--check", "--json", "--lang", "python"])
            .args(extra)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        serde_json::from_slice::<Value>(&out.stdout).unwrap()
    };
    for cwd in [home, &outside] {
        let data = check(cwd, &[]);
        assert_eq!(data["scope"], "global");
        assert_eq!(data["workspaces"][0]["status"], "verified");
        assert!(data["hints"].as_array().unwrap().is_empty());
        assert!(!cwd.join(".codegraph").exists());
    }
    for data in [
        check(&project, &[]),
        check(home, &["--root", "outside/repo"]),
    ] {
        assert_eq!(data["index"], "missing");
        assert!(data.get("scope").is_none());
    }
}

#[test]
fn global_probe_finds_native_through_a_package_manager_link() {
    use std::os::unix::fs::symlink;
    let d = tempfile::tempdir().unwrap();
    let root = d.path();
    for path in ["bin", "package/bin", "package/libexec", ".config/codegraph"] {
        fs::create_dir_all(root.join(path)).unwrap();
    }
    fs::copy(
        env!("CARGO_BIN_EXE_codegraph"),
        root.join("package/bin/codegraph"),
    )
    .unwrap();
    symlink("../package/bin/codegraph", root.join("bin/codegraph")).unwrap();
    symlink(
        "/bin/sh",
        root.join("package/libexec/codegraph-native-python"),
    )
    .unwrap();
    fs::write(
        root.join(".config/codegraph/config.toml"),
        "[python]\nmode='native'",
    )
    .unwrap();
    let out = Command::new(root.join("bin/codegraph"))
        .current_dir(root)
        .env("HOME", root)
        .env_remove("CODEGRAPH_NATIVE_PYTHON")
        .args(["doctor", "--lang", "python"])
        .output()
        .unwrap();
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(
        out.status.success() && text.contains("native · ready"),
        "{text}"
    );
}
