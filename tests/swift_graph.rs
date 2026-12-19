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
        "func load(_ value: Int) {}\nfunc load(_ value: String) {}\nfunc start(_ input: Any) { load(input) }\n",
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

fn swift_pairs(source: &str) -> u64 {
    let d = tempfile::tempdir().unwrap();
    fs::write(d.path().join("Demo.swift"), source).unwrap();
    let stats = run(d.path(), &["dev", "stats"]);
    stats["codegraph"]["pairs"].as_u64().unwrap()
}
#[test]
fn swift_signature_evidence() {
    assert_eq!(
        swift_pairs(
            r#"
func load(_ i: Int) {}
func load(_ s: String) {}
func load(label s: String, count: Int = 0) {}
func run() { load(1); load("a"); load(label:"x") }
"#
        ),
        3
    );
    assert_eq!(
        swift_pairs(
            r#"
func log(_ s:String,_ args:CVarArg...) {}
func wait(timeout:Int=0, condition:()->Bool) {}
func run(){ log("hi"); wait { true } }
"#
        ),
        2
    );
    assert_eq!(
        swift_pairs("struct A { var value:Int {1} }\nfunc f(){ A().value() }"),
        0
    );
}
#[test]
fn swift_inheritance_and_context() {
    assert_eq!(
        swift_pairs(
            r#"
class Base { init(value:Int) {} }
class Child: Base {
 init(name:String) { super.init(value:1) }
 convenience init() { self.init(name:"a") }
}
func make(){ let _:Child = .init() }
"#
        ),
        3
    );
    assert_eq!(
        swift_pairs(
            "protocol P {}\nextension P { func go(){} }\nstruct S:P {}\nfunc f(_ s:S){ s.go() }"
        ),
        1
    );
    assert_eq!(
        swift_pairs(
            "enum State { case ok(Int) }\nfunc ok(_ n:Int){}\nfunc f()->State { return .ok(1) }"
        ),
        0
    );
}
#[test]
fn swift_shared_flow() {
    let base = "struct Item { func act() {} }\n";
    for case in [
        "struct Box<T>{let value:T}\nfunc f(_ b:Box<Item>){ b.value.act() }",
        "func f(_ a:[Item]) { for i in a { i.act() } }",
        "func f(_ a:[Item]) { a.filter { $0.act(); return true } }",
        "func f(_ a:Item?) { guard let a else {return}; a.act() }",
        "func f(_ a:Item?) { if let i = a { i.act() } }",
        "func f(_ a:Item?) { a?.act() }",
        "import SwiftUI\nextension View { func decorate()->some View {self} }\nfunc f(){ Text(\"x\").padding().decorate() }",
    ] {
        assert_eq!(swift_pairs(&format!("{base}{case}")), 1, "{case}")
    }
}
#[test]
fn swift_target_visibility_and_relink() {
    for (file, manifest) in [
        (
            "Package.swift",
            r#"let package=Package(name:"Root",targets:[.target(name:"Core"),.testTarget(name:"Suite",dependencies:["Core"])])"#,
        ),
        (
            "project.yml",
            "targets:\n  Core:\n    sources:\n      - Sources/Core\n  Suite:\n    sources:\n      - Tests/Suite\n    dependencies:\n      - target: Core\n",
        ),
        (
            "Root.xcodeproj/project.pbxproj",
            "{ objects = { A = { isa = PBXNativeTarget; name = Core; fileSystemSynchronizedGroups = ( G, ); }; G = { path = Sources/Core; }; B = { isa = PBXNativeTarget; name = Suite; fileSystemSynchronizedGroups = ( H, ); dependencies = ( D, ); }; H = { path = Tests/Suite; }; D = { target = A; }; }; }",
        ),
    ] {
        let d = tempfile::tempdir().unwrap();
        let p = d.path();
        for dir in ["Sources/Core", "Tests/Suite", "Root.xcodeproj"] {
            fs::create_dir_all(p.join(dir)).unwrap();
        }
        fs::write(p.join(file), manifest).unwrap();
        fs::write(
            p.join("Sources/Core/Core.swift"),
            "struct Item { func act(){} }\nfunc make() -> Item { Item() }",
        )
        .unwrap();
        let suite = p.join("Tests/Suite/Test.swift");
        for (import, pairs) in [("@testable import Core", 2), ("", 0)] {
            fs::write(
                &suite,
                format!("{import}\nfunc testIt() {{ make().act() }}"),
            )
            .unwrap();
            let stats = run(p, &["dev", "stats"]);
            assert_eq!(stats["codegraph"]["pairs"], pairs, "{file} {stats}");
        }
    }
}

#[test]
fn swift_recovery_preserves_calls_and_reports_unrecoverable_input() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    fs::write(
        p.join("Good.swift"),
        r#"
struct Record {
 let prefix:String
 let key:String
 var text:String {
   prefix + key + separator
       + value.replacingOccurrences(of: "a", with: "b" + prefix + "    ") + comment + suffix
 }
}
func f(){ helper() }
func helper(){}
"#,
    )
    .unwrap();
    fs::write(p.join("Bad.swift"), "struct Broken { func f( {").unwrap();
    let stats = run(p, &["dev", "stats"])["codegraph"].clone();
    assert_eq!(stats["incomplete_files"], 1, "{stats}");
    assert_eq!(stats["relations.parse-error"], 1);
    assert_eq!(stats["relations.parser-recovery"], 1);
    assert_eq!(stats["pairs"], 1);
}

#[test]
fn swift_nested_types_and_style_receivers() {
    let cases = [
        "struct Parent { func f(_ a:State){ a.item?.act() }; struct State { let item:Item? } }\nstruct State { let item:String }",
        "struct Parent { struct Row { let item:Item }; let rows:[Row]; func f(){ rows.reversed().first { row in rows.contains { _ in row.item.act(); return true } } } }",
        "func f(_ items:[Item]){ items.enumerated().forEach { index, value in value.act() } }",
        "import SwiftUI\nextension View {func decorate() -> some View {self}}\nstruct Style: ButtonStyle { func makeBody(configuration:Configuration)->some View { configuration.label.padding().decorate() } }",
        "import SwiftUI\nextension View {func decorate() -> some View {self}}\nfunc f(){ TextEditor(text:.constant(\"\" )).multilineTextAlignment(.leading).decorate() }",
    ];
    for case in cases {
        assert_eq!(
            swift_pairs(&format!("struct Item {{func act(){{}}}}\n{case}")),
            1,
            "{case}"
        )
    }
    assert_eq!(
        swift_pairs(
            "import SwiftUI\nextension View {func decorate()->some View {self}}\nstruct Other {func f(configuration:Configuration){configuration.label.decorate()}}"
        ),
        0
    );
}

#[test]
fn review_swift_integer_literal_conversion() {
    assert_eq!(
        swift_pairs("func scale(_ factor: Double) {}\nfunc run(){scale(2)}"),
        1
    );
    assert_eq!(
        swift_pairs("func scale(_ factor: Double) {}\nfunc run(x:Int){scale(x)}"),
        0
    );
    assert_eq!(
        swift_pairs("func scale(_ x: Int) {}\nfunc scale(_ x: Double) {}\nfunc run(){scale(2)}"),
        1
    );
}

#[test]
fn trailing_closure_selects_function_parameter() {
    assert_eq!(
        swift_pairs("func f(_ n:Int){}\nfunc f(_ body:()->Void){}\nfunc run(){ f {} }"),
        1
    );
}
