use serde_json::{Value, json};
use std::{
    io::Write,
    process::{Command, Stdio},
};

fn worker() -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_codegraph-native"));
    cmd.env("CARGO_NET_OFFLINE", "true")
        .env("CODEGRAPH_NATIVE_SITES", "1")
        .env("CODEGRAPH_NATIVE_GC", "1");
    cmd
}

fn request(payload: Value) -> std::process::Output {
    let mut child = worker()
        .args(["--prepared", "fixture"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(&serde_json::to_vec(&payload).unwrap())
        .unwrap();
    child.wait_with_output().unwrap()
}

#[test]
fn standalone_keeps_macro_and_conversion_across_collection() {
    let result = worker().arg("fixture").output().unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let rows: Vec<Value> = serde_json::Deserializer::from_slice(&result.stdout)
        .into_iter()
        .collect::<Result<_, _>>()
        .unwrap();
    let hits: Vec<_> = rows
        .iter()
        .filter(|r| r[0] == "site")
        .map(|r| json!([r[2], r[3]]))
        .collect();
    assert_eq!(
        hits,
        json!([
            [[0, 3, 46], [0, 2, 17]],
            [[0, 6, 13], [0, 4, 4]],
            [[0, 6, 24], [0, 2, 17]],
            [[0, 7, 21], [0, 2, 17]],
            [[0, 8, 7], [0, 3, 26]]
        ])
        .as_array()
        .unwrap()
        .clone()
    );
}

#[test]
fn prepared_remaps_file_ids_and_filters_unrequested_calls_and_unknown_targets() {
    let input = json!({"version":1,"sources":[{"path":"other.rs","defs":[],"calls":[]},
        {"path":"src/lib.rs","defs":[[3,26],[2,17]],"calls":[[6,13],[7,21],[8,7]]}]});
    let out = request(input);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let delta: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(
        delta,
        json!({"version":1,"calls":[[[1,7,21],[1,2,17]],[[1,8,7],[1,3,26]]]})
    );
}

#[test]
fn rejects_bad_version_before_analysis() {
    let out = request(json!({"version":0,"sources":[]}));
    assert!(!out.status.success());
    assert!(out.stdout.is_empty());
    assert!(String::from_utf8_lossy(&out.stderr).contains("incompatible native protocol"));
}

#[test]
fn independent_graph_includes_unrequested_macro_calls() {
    let out = worker().args(["--graph", "fixture"]).output().unwrap();
    assert!(out.status.success());
    let graph: codegraph_api::NativeGraph = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(graph.version, codegraph_api::GRAPH_PROTOCOL);
    assert_eq!(graph.language, "rust");
    let [ws] = graph.workspaces.as_slice() else {
        panic!()
    };
    assert_eq!(ws.definitions.len(), 4);
    assert_eq!(ws.sites.len(), 5);
    assert!(
        ws.sites
            .iter()
            .any(|(_, site, to)| *site == (0, 7, 21) && *to == Some((0, 2, 17)))
    );
}

#[test]
fn nested_workspace_exports_the_exact_definition_in_its_parent() {
    use std::fs;
    let root = std::env::temp_dir().join(format!("native-peer-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    for (path, name, extra, src) in [
        ("", "library", "", "pub fn actual() {}"),
        (
            "client",
            "client",
            "[dependencies]\nlibrary={path='..'}",
            "fn run(){library::actual();}",
        ),
    ] {
        let dir = root.join(path);
        fs::create_dir_all(dir.join("src")).unwrap();
        fs::write(
            dir.join("Cargo.toml"),
            format!(
                "[package]\nname='{name}'\nversion='1.0.0'\nedition='2021'\n[workspace]\n{extra}\n"
            ),
        )
        .unwrap();
        fs::write(dir.join("src/lib.rs"), src).unwrap();
    }
    let out = worker()
        .arg("--graph")
        .arg(&root)
        .arg("client")
        .output()
        .unwrap();
    fs::remove_dir_all(&root).unwrap();
    assert!(out.status.success(), "{:?}", out.stderr);
    let graph: codegraph_api::NativeGraph = serde_json::from_slice(&out.stdout).unwrap();
    let peers: Vec<_> = graph
        .workspaces
        .into_iter()
        .flat_map(|ws| ws.external)
        .collect();
    assert_eq!(peers, vec![((0, 1, 19), "src/lib.rs".into(), 1, 8)]);
}

#[test]
fn metadata_never_creates_a_missing_project_lockfile() {
    use std::fs;
    let dir = std::env::temp_dir().join(format!("cg-no-lock-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    fs::create_dir(dir.join("src")).unwrap();
    fs::write(
        dir.join("Cargo.toml"),
        "[package]\nname='demo'\nversion='1.0.0'\nedition='2021'\n",
    )
    .unwrap();
    fs::write(dir.join("src/lib.rs"), "pub fn item() {}").unwrap();
    let out = worker().arg("--graph").arg(&dir).output().unwrap();
    let wrote = dir.join("Cargo.lock").exists();
    fs::remove_dir_all(&dir).unwrap();
    assert!(out.status.success(), "{:?}", out.stderr);
    assert!(!wrote, "Native created Cargo.lock");
}

#[test]
fn missing_sources_do_not_invoke_rustup() {
    use std::{fs, os::unix::fs::PermissionsExt};
    let dir = std::env::temp_dir().join(format!("cg-no-src-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let script = dir.join("rustc");
    fs::write(&script,"#!/bin/sh\nif [ \"$1 $2\" = '--print sysroot' ]; then echo \"$EMPTY_SYSROOT\"; else exec \"$REAL_COMPILER\" \"$@\"; fi\n").unwrap();
    let proxy = dir.join("rustup");
    fs::write(
        &proxy,
        "#!/bin/sh\necho \"$@\" >> \"$EMPTY_SYSROOT/log\"; exit 1\n",
    )
    .unwrap();
    for f in [&proxy, &script] {
        fs::set_permissions(f, fs::Permissions::from_mode(0o700)).unwrap();
    }
    let out = worker()
        .args(["--graph", "fixture"])
        .env("EMPTY_SYSROOT", &dir)
        .env(
            "REAL_COMPILER",
            String::from_utf8(
                Command::new("rustup")
                    .args(["which", "rustc"])
                    .output()
                    .unwrap()
                    .stdout,
            )
            .unwrap()
            .trim(),
        )
        .env("RUSTC", &script)
        .env("RUSTUP", &proxy)
        .env_remove("RUST_SRC_PATH")
        .env(
            "PATH",
            format!("{}:{}", dir.display(), std::env::var("PATH").unwrap()),
        )
        .output()
        .unwrap();
    let log = fs::read_to_string(dir.join("log")).unwrap_or_default();
    fs::remove_dir_all(&dir).unwrap();
    assert!(!log.contains("component add"), "{log}");
    assert!(!out.status.success() && String::from_utf8_lossy(&out.stderr).contains("rust-src"));
}
#[test]
fn only_test_gated_functions_are_tests() {
    use std::fs;
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    fs::create_dir(root.join("src")).unwrap();
    fs::write(
        root.join("Cargo.toml"),
        "[package]\nname='probe'\nversion='0.1.0'\n",
    )
    .unwrap();
    fs::write(
        root.join("src/lib.rs"),
        r#"
 #[cfg(test)] fn gated(){}
 #[cfg(all(test,unix))] fn combined(){}
 #[cfg(any(test,unix))] fn shared(){}
 struct S;
 #[cfg(test)] impl S {fn method(){}}
 #[contest] fn ordinary(){}
 "#,
    )
    .unwrap();
    let out = worker().arg("--graph").arg(&root).output().unwrap();
    let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
    let defs = doc["workspaces"][0]["definitions"].as_array().unwrap();
    for (name, expected) in [
        ("gated", true),
        ("combined", true),
        ("shared", false),
        ("method", true),
        ("ordinary", false),
    ] {
        assert_eq!(
            defs.iter().find(|d| d["name"] == name).unwrap()["test"],
            expected,
            "{name}"
        );
    }
}
#[test]
fn metadata_uses_the_probed_cargo_proxy() {
    use std::{fs, os::unix::fs::PermissionsExt};
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    fs::create_dir_all(root.join("home/bin")).unwrap();
    fs::create_dir(root.join("src")).unwrap();
    fs::write(
        root.join("Cargo.toml"),
        "[package]\nname='probe'\nversion='0.1.0'\n",
    )
    .unwrap();
    fs::write(root.join("src/lib.rs"), "fn api(){}").unwrap();
    let proxy = root.join("home/bin/cargo");
    fs::write(&proxy,r#"#!/bin/sh
if [ "$1" = --version ]; then echo 'cargo 1.96.0'; exit 0; fi
if [ "$1" = metadata ] && [ "$PWD/home" = "$CARGO_HOME" ]; then
 case " $* " in *" --locked "*) echo locked >> "$CARGO_HOME/log";; *) echo unlocked >> "$CARGO_HOME/log";; esac
fi
exit 1
"#).unwrap();
    fs::set_permissions(&proxy, fs::Permissions::from_mode(0o700)).unwrap();
    let _ = worker()
        .env("CARGO_HOME", root.join("home"))
        .arg("--graph")
        .arg(&root)
        .output()
        .unwrap();
    let log = fs::read_to_string(root.join("home/log")).unwrap();
    assert!(!log.contains("unlocked"), "{log}");
}

#[test]
fn inactive_inherent_calls_keep_the_exact_receiver() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("src")).unwrap();
    std::fs::write(
        dir.path().join("Cargo.toml"),
        "[package]\nname='demo'\nversion='0.1.0'\nedition='2024'\n[features]\nui=[]\n",
    )
    .unwrap();
    std::fs::write(dir.path().join("src/lib.rs"),"struct A; struct B;\nimpl A { fn paint(&self){} }\nimpl B { fn paint(&self){} }\n#[cfg(feature=\"ui\")] impl A { fn render(&self){ self.paint(); } }").unwrap();
    let out = worker().arg("--graph").arg(dir.path()).output().unwrap();
    assert!(
        out.status.success(),
        "{:?}",
        String::from_utf8_lossy(&out.stderr)
    );
    let g: codegraph_api::NativeGraph = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(g.workspaces[0].conditional.len(), 1);
    assert!(
        g.workspaces[0]
            .sites
            .iter()
            .any(|(from, _, to)| from.1 == 4 && to.is_some_and(|p| p.1 == 2))
    );
}

#[test]
fn expression_macro_paths_resolve_in_scope_without_proc_macros() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("src")).unwrap();
    std::fs::write(
        dir.path().join("Cargo.toml"),
        "[package]\nname='example'\nversion='0.1.0'\nedition='2024'\n",
    )
    .unwrap();
    std::fs::write(dir.path().join("src/lib.rs"),"mod service {pub fn fetch(){}}\nfn fetch(){}\nfn caller(){futures::try_join!(service::fetch(), missing::fetch());}").unwrap();
    let out = worker().arg("--graph").arg(dir.path()).output().unwrap();
    assert!(out.status.success());
    let g: codegraph_api::NativeGraph = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(
        g.workspaces[0]
            .sites
            .iter()
            .filter_map(|(_, _, to)| to.map(|p| p.1))
            .collect::<Vec<_>>(),
        [1]
    );
}

#[test]
fn parallel_discovery_preserves_caller_and_unicode_columns_across_batches() {
    use std::fs;
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    fs::create_dir(root.join("src")).unwrap();
    fs::write(
        root.join("Cargo.toml"),
        "[package]\nname='calls'\nversion='0.1.0'\n",
    )
    .unwrap();
    let mut lib = String::from("fn target() {}\n");
    for i in 0..14 {
        lib.push_str(&format!("mod m{i:02};\n"));
        fs::write(
            root.join(format!("src/m{i:02}.rs")),
            "fn run() { /* λ */ crate::target(); }\n",
        )
        .unwrap();
    }
    fs::write(root.join("src/lib.rs"), lib).unwrap();
    let output = worker()
        .env("CODEGRAPH_NATIVE_THREADS", "3")
        .env("CODEGRAPH_NATIVE_SITES", "6")
        .arg("--graph")
        .arg(&root)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let graph: Value = serde_json::from_slice(&output.stdout).unwrap();
    let sites = graph["workspaces"][0]["sites"].as_array().unwrap();
    assert_eq!(sites.len(), 14);
    for i in 1..=14 {
        assert_eq!(sites[i - 1], json!([[i, 1, 4], [i, 1, 27], [0, 1, 4]]));
    }
}
