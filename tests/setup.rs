use std::{fs, os::unix::fs::symlink, path::Path, process::Command};

fn cli(root: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_codegraph"));
    cmd.current_dir(root).env("HOME", root).env("TMPDIR", root);
    cmd
}

#[test]
fn opt_out_then_install_and_preserve_edits() {
    let d = tempfile::tempdir().unwrap();
    let root = d.path();
    let skill = root.join(".agents/skills/codegraph/SKILL.md");
    assert!(
        cli(root)
            .args(["init", "--index-only", "--no-skill"])
            .output()
            .unwrap()
            .status
            .success()
    );
    assert!(!skill.exists());
    assert!(
        cli(root)
            .args(["skill", "install"])
            .output()
            .unwrap()
            .status
            .success()
    );
    assert_eq!(
        fs::read_to_string(&skill).unwrap(),
        include_str!("../skills/codegraph/SKILL.md")
    );
    fs::write(&skill, "custom").unwrap();
    let out = cli(root).args(["skill", "update"]).output().unwrap();
    assert!(out.status.success() && String::from_utf8_lossy(&out.stdout).contains("modified"));
    assert_eq!(fs::read_to_string(skill).unwrap(), "custom");
}

#[test]
fn init_and_update_leave_external_skills_alone() {
    let d = tempfile::tempdir().unwrap();
    let root = d.path();
    let external = tempfile::tempdir().unwrap();
    let dest = root.join(".agents/skills/codegraph");
    fs::create_dir_all(dest.parent().unwrap()).unwrap();
    symlink(external.path(), &dest).unwrap();
    for args in [["init", "--index-only"], ["skill", "update"]] {
        assert!(cli(root).args(args).output().unwrap().status.success());
        assert_eq!(fs::read_link(&dest).unwrap(), external.path());
        assert_eq!(fs::read_dir(external.path()).unwrap().count(), 0);
    }
}

#[test]
fn duplicate_switch_explains_sections_without_values() {
    let d = tempfile::tempdir().unwrap();
    let root = d.path();
    fs::write(
        root.join("config.toml"),
        "enabled=true\nenabled=false # private-value\n",
    )
    .unwrap();
    let out = cli(root)
        .args(["doctor", "--config", "config.toml"])
        .output()
        .unwrap();
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        !out.status.success()
            && err.contains("[logging]")
            && err.contains("[journal]")
            && !err.contains("private-value"),
        "{err}"
    );
}
