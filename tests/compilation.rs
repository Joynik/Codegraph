use codegraph::Index;
use std::{fs, path::Path};

fn setup() -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    for (dir, source) in [
        ("shared", "struct API { static func read() {} }"),
        ("app", "func app(){API.read()}"),
        ("checks", "func check(){API.read();app()}"),
    ] {
        fs::create_dir(d.path().join(dir)).unwrap();
        fs::write(d.path().join(dir).join("main.swift"), source).unwrap();
    }
    d
}
fn inspect(root: &Path) -> (Vec<String>, Vec<String>) {
    let root = root.canonicalize().unwrap();
    Index::refresh(&root).unwrap();
    let index = Index::current(&root).unwrap();
    let g = index.graph().unwrap();
    let mut calls = vec![];
    for (_, f) in g.definitions() {
        for id in f.calls.iter().filter_map(|c| c.to) {
            calls.push(format!("{}->{}", f.name, g.function(id).name));
        }
    }
    calls.sort();
    let mut links = g
        .files
        .iter()
        .flat_map(|m| &m.relations)
        .chain(g.configs.values().flat_map(|c| &c.build_links))
        .filter(|r| matches!(r.kind.as_str(), "compiles" | "launches" | "embeds"))
        .map(|r| r.kind.clone())
        .collect::<Vec<_>>();
    links.sort();
    (calls, links)
}

#[test]
fn shared_file_does_not_merge_units_and_edit_relinks() {
    let d = setup();
    let path = d.path().join("build.sh");
    fs::write(&path,"swiftc shared/main.swift app/main.swift -o bin\nxcrun swiftc shared/main.swift checks/main.swift -o test\n").unwrap();
    let (calls, relations) = inspect(d.path());
    assert_eq!(calls, ["app->read", "check->read"]);
    assert_eq!(relations.len(), 4);
    fs::write(
        &path,
        "swiftc ../escape.swift $FILE\n# swiftc shared/main.swift app/main.swift\n",
    )
    .unwrap();
    assert_eq!(inspect(d.path()), (vec![], vec![]));
}

#[test]
fn command_artifacts_are_evidence_not_calls() {
    let d = setup();
    fs::write(d.path().join("build.rs"),r#"fn build(){
        let dir=PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
        let bin=dir.join("tool");
        Command::new("xcrun").args(["swiftc","shared/main.swift","app/main.swift","-o"]).arg(&bin).status();
        Command::new(bin).output();
        let _=include_bytes!(concat!(env!("OUT_DIR"), "/tool"));
        Command::new("echo").args(["swiftc","checks/main.swift"]).status();
    }"#).unwrap();
    let (calls, relations) = inspect(d.path());
    assert_eq!(calls, ["app->read"]);
    assert_eq!(
        relations,
        [
            "compiles", "compiles", "embeds", "embeds", "launches", "launches"
        ]
    );
}

#[test]
fn explicit_current_directory_resolves_build_inputs() {
    let d = setup();
    fs::write(
        d.path().join("build.sh"),
        "swiftc ./shared/main.swift app/main.swift -o bin\n",
    )
    .unwrap();
    let (calls, relations) = inspect(d.path());
    assert!(calls.iter().any(|call| call == "app->read"));
    assert_eq!(relations, ["compiles", "compiles"]);
}
