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
