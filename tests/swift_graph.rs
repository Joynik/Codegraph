use std::{fs, path::Path, process::Command};

fn run(root: &Path, args: &[&str]) -> serde_json::Value {
    let out = Command::new(env!("CARGO_BIN_EXE_codegraph"))
        .current_dir(root)
        .env("HOME", root)
        .env("TMPDIR", root)
        .args(args)
        .arg("--json")
        .output()
        .unwrap();
    assert!(
        out.status.success() || out.status.code() == Some(2),
        "{out:?}"
    );
    serde_json::from_slice(&out.stdout).unwrap()
}

#[test]
fn swift_snapshot_tracks_scoped_calls_types_and_changes() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    fs::write(
        p.join("Store.swift"),
        "struct Store { func save() {} }\nstruct Other { func save() {} }\n",
    )
    .unwrap();
    fs::write(p.join("View.swift"),"extension Store { func flush() { self.save() } }\nstruct View { var body: Int { let s = Store(); s.flush(); return 1 } }\n").unwrap();
    fs::write(
        p.join("ViewTests.swift"),
        "func testFlush() { Store().flush() }\n",
    )
    .unwrap();
    let stats = || run(p, &["dev", "stats"])["codegraph"].clone();
    let counts = stats();
    assert_eq!(counts["functions"], 5, "{counts}");
    assert_eq!(counts["types"], 3);
    assert_eq!(counts["main_pairs"], 2);
    assert_eq!(counts["test_pairs"], 1);
    let report = run(p, &["callers", "Store.save", "--safe", "--tests"]);
    assert!(report.to_string().contains("View.swift:1:"), "{report}");
    fs::write(
        p.join("View.swift"),
        "extension Store { func flush() {} }\n",
    )
    .unwrap();
    assert_eq!(stats()["main_pairs"], 0);
}

#[test]
fn swift_overloads_do_not_guess_by_name() {
    let d = tempfile::tempdir().unwrap();
    fs::write(
        d.path().join("Demo.swift"),
        "func load(_ value: Int) {}\nfunc load(_ value: String) {}\nfunc start() { load(1) }\n",
    )
    .unwrap();
    let stats = run(d.path(), &["dev", "stats"])["codegraph"].clone();
    assert_eq!(stats["functions"], 3, "{stats}");
    assert_eq!(stats["pairs"], 0);
}

#[test]
fn swift_explicit_initializer_is_scoped_to_its_type() {
    let d = tempfile::tempdir().unwrap();
    fs::write(
        d.path().join("App.swift"),
        "struct A { init() {} }\nstruct B { init() {} }\nfunc make() { _ = A() }\n",
    )
    .unwrap();
    let report = run(d.path(), &["callers", "A.init", "--safe"]);
    assert!(report.to_string().contains("App.swift:3:"), "{report}");
    assert_eq!(run(d.path(), &["dev", "stats"])["codegraph"]["pairs"], 1);
}

#[test]
fn swift_local_binding_starts_after_its_initializer() {
    let d = tempfile::tempdir().unwrap();
    fs::write(
        d.path().join("Demo.swift"),
        "func model() -> () -> Int { { 1 } }\nfunc make() { let model = model(); _ = model() }",
    )
    .unwrap();
    let data = run(d.path(), &["dev", "stats"]);
    assert_eq!(data["codegraph"]["call_sites"], 1, "{data}");
}

#[test]
fn swift_operator_operands_keep_individual_calls() {
    let d = tempfile::tempdir().unwrap();
    fs::write(d.path().join("Demo.swift"),"func a() -> Int { 1 }\nfunc b() -> Int { 2 }\nfunc ready() -> Bool { true }\nfunc total() -> Int { guard !ready() else { return 0 }; return a() + b() + a() }").unwrap();
    let data = run(d.path(), &["dev", "stats"]);
    assert_eq!(data["codegraph"]["pairs"], 3, "{data}");
    assert_eq!(data["codegraph"]["call_sites"], 4);
}

#[test]
fn swift_comparison_aligns_unique_declarations_but_not_overloads() {
    let d = tempfile::tempdir().unwrap();
    fs::write(
        d.path().join("App.swift"),
        "@MainActor\nfunc work() {}\nfunc load(_ n:Int) {}\n\nfunc load(_ s:String) {}\n",
    )
    .unwrap();
    fs::write(d.path().join("export.json"),r#"{"nodes":[{"id":"a","label":".work()","source_file":"App.swift","source_location":"L1"},{"id":"b","label":"load()","source_file":"App.swift","source_location":"L4"}],"links":[]}"#).unwrap();
    let data = run(
        d.path(),
        &["dev", "diff", "difference", "--graph", "export.json"],
    );
    assert_eq!(data["shared"]["functions"], 1, "{data}");
    assert_eq!(
        data["details"]["functions"]["graphify_only"][0],
        "App.swift:4 load"
    );
}
