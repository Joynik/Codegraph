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

fn index(root: &std::path::Path) -> codegraph::Index {
    let out = cli(root).args(["init", "--index-only"]).output().unwrap();
    assert!(out.status.success(), "{out:?}");
    codegraph::Index::current(&root.canonicalize().unwrap()).unwrap()
}
fn pairs(root: &std::path::Path) -> Vec<(String, String)> {
    let snapshot = index(root);
    let graph = snapshot.graph().unwrap();
    let mut result = Vec::new();
    for (_, f) in graph.definitions() {
        for c in &f.calls {
            if let Some(to) = c.to {
                result.push((f.name.clone(), graph.function(to).name.clone()));
            }
        }
    }
    result
}
#[test]
fn tsconfig_aliases_relink_unchanged_callers_and_reject_ambiguous_fallbacks() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir(root.join("ui")).unwrap();
    fs::write(
        root.join("ui/button.tsx"),
        "export function Button(){return <div/>}",
    )
    .unwrap();
    fs::write(
        root.join("app.tsx"),
        "import {Button} from '@/button'; function View(){return <Button/>}",
    )
    .unwrap();
    let config = root.join("tsconfig.json");
    fs::write(
        &config,
        r#"{// paths
    "compilerOptions":{"paths":{"@/*":["./ui/*"],},},}"#,
    )
    .unwrap();
    assert_eq!(pairs(root), vec![("View".into(), "Button".into())]);
    fs::write(
        &config,
        r#"{"compilerOptions":{"paths":{"@/*":["./missing/*","./ui/*"]}}}"#,
    )
    .unwrap();
    assert!(pairs(root).is_empty());
    fs::remove_file(config).unwrap();
    assert!(pairs(root).is_empty());
}
#[test]
fn rust_module_aliases_and_parent_imports_resolve_across_files() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir(root.join("src")).unwrap();
    fs::write(
        root.join("src/lib.rs"),
        "mod storage; mod client; fn shared() {}",
    )
    .unwrap();
    fs::write(root.join("src/storage.rs"), "pub fn store() {}").unwrap();
    fs::write(
        root.join("src/client.rs"),
        "use crate::storage as db; use super::shared; fn run(){db::store(); shared();}",
    )
    .unwrap();
    assert_eq!(
        pairs(root),
        vec![
            ("run".into(), "store".into()),
            ("run".into(), "shared".into())
        ]
    );
}
#[test]
fn relations_report_types_imports_and_configuration_without_values() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(
        root.join("app.ts"),
        "import {Base} from './types';\nexport class View implements Base {}",
    )
    .unwrap();
    fs::write(root.join("types.ts"), "export interface Base {}").unwrap();
    fs::write(root.join("Cargo.toml"), "[package]\nname='private-value'").unwrap();
    fs::create_dir_all(root.join(".github/workflows")).unwrap();
    fs::write(
        root.join(".github/workflows/check.yml"),
        "name: private-value",
    )
    .unwrap();
    let out = cli(root).args(["relations", "--json"]).output().unwrap();
    assert!(out.status.success(), "{out:?}");
    let response = String::from_utf8(out.stdout).unwrap();
    assert!(!response.contains("private-value"));
    for needle in [
        "implements",
        "View",
        "Base",
        "import",
        "export",
        "interface",
        "Cargo.toml",
        ".github/workflows/check.yml",
        "app.ts:2:",
    ] {
        assert!(response.contains(needle), "{response}");
    }
}

#[test]
fn configuration_filter_is_exact_and_mapping_has_a_source_location() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("app.config.ts"), "export function config(){}").unwrap();
    fs::write(
        root.join("tsconfig.json"),
        "{\n\"compilerOptions\":{\"paths\":{\n\"alias\":[\"./src/index\"]}}}",
    )
    .unwrap();
    let query = |kind: &str| {
        let out = cli(root)
            .args(["relations", kind, "--json"])
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        serde_json::from_slice::<serde_json::Value>(&out.stdout).unwrap()
    };
    assert_eq!(query("config")["rows"].as_array().unwrap().len(), 1);
    assert_eq!(query("paths")["rows"][0]["site"], "tsconfig.json:3:1");
}

#[test]
fn type_signatures_do_not_become_function_bodies() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("app.ts"), "type Options = { run: () => void }").unwrap();
    fs::write(root.join("lib.rs"), "trait Store { fn save(&self); }").unwrap();
    let snapshot = index(root);
    let graph = snapshot.graph().unwrap();
    assert_eq!(graph.definitions().count(), 0);
    assert_eq!(
        graph
            .files
            .iter()
            .flat_map(|m| &m.relations)
            .filter(|r| r.kind == "signature")
            .count(),
        2
    );
}

#[test]
fn reference_covers_every_public_command_and_option() {
    let dir = tempfile::tempdir().unwrap();
    let out = cli(dir.path()).arg("-h").output().unwrap();
    assert!(out.status.success());
    let help = String::from_utf8(out.stdout).unwrap();
    let reference = include_str!("../docs/commands.md");
    let mut commands = 0;
    let mut options = 0;
    for line in help.lines().map(str::trim) {
        if let Some((name, _)) = line.strip_prefix("- ").and_then(|s| s.split_once(':')) {
            assert!(
                reference.lines().any(|h| h == format!("### {name}")),
                "missing {name}"
            );
            commands += 1;
        } else if line.starts_with('-') {
            for option in line.split_whitespace().take_while(|w| w.starts_with('-')) {
                let flag = option.trim_end_matches(',');
                assert!(
                    reference
                        .split("## All options")
                        .nth(1)
                        .unwrap()
                        .contains(&format!("`{flag}")),
                    "missing {flag}"
                );
                options += 1;
            }
        }
    }
    assert!(commands > 0 && options > 0);
}

#[test]
fn version_aliases_match_and_are_discoverable() {
    let dir = tempfile::tempdir().unwrap();
    for flag in ["-V", "-v", "--version"] {
        let out = cli(dir.path()).arg(flag).output().unwrap();
        assert!(out.status.success(), "{out:?}");
        assert_eq!(
            String::from_utf8(out.stdout).unwrap(),
            format!("codegraph {}\n", env!("CARGO_PKG_VERSION"))
        );
        assert!(out.stderr.is_empty());
        for args in [vec![], vec!["-h"], vec!["--help"]] {
            let help = cli(dir.path()).args(args).output().unwrap();
            assert!(
                String::from_utf8_lossy(&help.stdout).contains(flag),
                "{flag}"
            );
        }
    }
}
