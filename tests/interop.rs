use codegraph::Index;
use std::{fs, path::Path};
fn put(dir: &Path, file: &str, text: &str) {
    fs::write(dir.join(file), text).unwrap()
}
fn links(dir: &Path) -> Vec<String> {
    let root = dir.canonicalize().unwrap();
    Index::refresh(&root).unwrap();
    let index = Index::current(&root).unwrap();
    let graph = index.graph().unwrap();
    let mut found = graph
        .files
        .iter()
        .flat_map(|m| m.relations.iter())
        .filter(|r| codegraph::graph::interop::kind(&r.kind))
        .map(|r| format!("{} {}", r.kind, r.symbol))
        .collect::<Vec<_>>();
    found.sort();
    found
}
#[test]
fn explicit_abi_symbols_only_and_relink_after_rename() {
    let d = tempfile::tempdir().unwrap();
    let root = d.path();
    put(
        root,
        "native.rs",
        r#"#[unsafe(no_mangle)]
pub extern "C" fn encode(){}
extern "C" { #[link_name = "receive"] fn read(); }
fn ignored(){}"#,
    );
    put(
        root,
        "client.swift",
        r#"@_silgen_name("encode")
func send()
@_cdecl("receive")
func handle() {}
@_silgen_name("ignored")
func missing()"#,
    );
    assert_eq!(links(root), ["ffi-symbol encode", "ffi-symbol receive"]);
    put(root, "native.rs", "fn encode() {}");
    assert!(links(root).is_empty());
}
#[test]
fn process_arguments_and_pipes_follow_only_launched_script() {
    let d = tempfile::tempdir().unwrap();
    let root = d.path();
    put(
        root,
        "main.rs",
        r#"fn start(){
        Command::new("python3").args(["worker.py","arg"]).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn();
    }"#,
    );
    for file in ["worker.py", "other.py"] {
        put(
            root,
            file,
            "import sys\nprint(sys.argv[1],sys.argv[2],sys.stdin.read())\n",
        )
    }
    assert_eq!(
        links(root),
        [
            "process-arg argv[1]",
            "process-entry worker.py",
            "stdio stdin",
            "stdio stdout"
        ]
    );
    put(root, "main.rs", "fn start(){}");
    assert!(links(root).is_empty());
}
#[test]
fn socket_and_file_match_literals_and_reject_duplicate_producers() {
    let d = tempfile::tempdir().unwrap();
    let root = d.path();
    let source =
        r#"fn host(){UnixListener::bind("worker.sock");std::fs::write("result.json",data);}"#;
    put(root, "main.rs", source);
    put(
        root,
        "worker.py",
        r#"import socket
sock=socket.socket(socket.AF_UNIX)
sock.connect("worker.sock")
open("result.json","r")
open("other.json")
"#,
    );
    assert_eq!(
        links(root),
        ["file-transfer literal-path", "unix-socket connect"]
    );
    put(root, "extra.rs", source);
    assert!(links(root).is_empty());
}
#[test]
fn wire_keys_include_flatten_renames_and_skip() {
    let d = tempfile::tempdir().unwrap();
    let root = d.path();
    put(
        root,
        "wire.rs",
        r#"#[derive(Serialize)]
struct Parent { pid:i32 }
#[derive(serde::Serialize)]
struct State {
    #[serde(flatten)] base:Parent,
    #[serde(rename="created_at")] time:String,
    #[serde(skip)] local:String,
}
fn write(path:Path,item:State){serde_json::to_writer(&mut temp,item);temp.persist(path);}"#,
    );
    let swift = r#"struct State: Decodable {
    let pid: Int
    let time: String
    enum CodingKeys: String, CodingKey {
        case pid
        case time = "created_at"
    }
}
func read(){let x = try JSONDecoder().decode(State.self, from: Data(contentsOf: url))}"#;
    put(root, "client.swift", swift);
    assert_eq!(links(root), ["file-candidate State", "wire-schema State"]);
    put(
        root,
        "client.swift",
        &swift.replace("created_at", "modified_at"),
    );
    assert!(links(root).is_empty());
}

#[test]
fn positional_arguments_cross_interpreters_without_shell_guessing() {
    let d = tempfile::tempdir().unwrap();
    let root = d.path();
    put(
        root,
        "host.py",
        r#"import subprocess
subprocess.run(["node","tool.js","one"],capture_output=True)
subprocess.run(["node","ignored.js","two"],shell=True)
"#,
    );
    put(root, "tool.js", r#"console.log(process.argv[2]);"#);
    put(root, "ignored.js", r#"console.log(process.argv[2]);"#);
    assert_eq!(
        links(root),
        [
            "process-arg argv[1]",
            "process-entry tool.js",
            "stdio stdout"
        ]
    );
}

#[test]
fn direct_build_relinks_entry_arguments_and_does_not_mix_assemblies() {
    let d = tempfile::tempdir().unwrap();
    let root = d.path();
    put(
        root,
        "test.rs",
        r#"fn main(){
        let bin = dir.join("demo");
        Command::new("swiftc").args(["App.swift","-o"]).arg(&bin).status();
        Command::new(bin).arg("value").output();
    }"#,
    );
    put(
        root,
        "App.swift",
        "@main\nstruct App { static func main(){ let x = CommandLine.arguments[1] } }",
    );
    assert_eq!(links(root), ["process-arg argv[1]", "process-entry demo"]);
    put(root, "App.swift", "struct App {}");
    assert!(links(root).is_empty());
}

#[test]
fn bundle_uses_the_installer_for_the_same_argument() {
    let d = tempfile::tempdir().unwrap();
    let root = d.path();
    put(
        root,
        "build.rs",
        r#"fn build(){
        let out=PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
        Command::new("swiftc").args(["App.swift","-o"]).arg(out.join("Widget")).status();
    }"#,
    );
    let source = r#"fn install(bundle: &Path){let _=include_bytes!(concat!(env!("OUT_DIR"), "/Widget"));}
fn start(bundle:&Path, other:&Path){
    install(bundle);
    Command::new("/usr/bin/open").arg("-a").arg(bundle).arg("--args").arg("example").status();
}"#;
    put(root, "host.rs", source);
    put(
        root,
        "App.swift",
        "@main\nstruct App { static func main(){ let argv = CommandLine.arguments\nlet x = argv[1] } }",
    );
    assert_eq!(links(root), ["process-arg argv[1]", "process-entry Widget"]);
    put(
        root,
        "host.rs",
        &source.replace("install(bundle);", "install(other);"),
    );
    assert!(links(root).is_empty());
}

#[test]
fn native_installer_sites_are_visible_to_bridges() {
    let d = tempfile::tempdir().unwrap();
    let root = d.path();
    put(
        root,
        "build.rs",
        r#"fn build(){
        let out=PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
        Command::new("swiftc").args(["App.swift","-o"]).arg(out.join("Widget")).status();
    }"#,
    );
    let source = r#"fn install(bundle: &Path){let _=include_bytes!(concat!(env!("OUT_DIR"), "/Widget"));}
fn start(bundle:&Path, other:&Path){
    install(bundle);
    Command::new("/usr/bin/open").arg("-a").arg(bundle).arg("--args").arg("example").status();
}"#;
    put(root, "host.rs", source);
    put(
        root,
        "App.swift",
        "@main\nstruct App { static func main(){ let argv = CommandLine.arguments\nlet x = argv[1] } }",
    );

    let base = root.canonicalize().unwrap();
    let _scope = codegraph::native::select(
        &base,
        vec![codegraph::native::Provider {
            language: "rust".into(),
            identity: 42,
            markers: &[],
            dependency_stamp: |_, _| 0,
            dynamic: false,
            analyze: Box::new(|_, _| {
                Ok(serde_json::from_value(
                    serde_json::json!({"version":2,"language":"rust","workspaces":[{"files":["host.rs","build.rs"],"partial":false,"definitions":[
     {"at":[0,1,4],"name":"install","owner":"","end":1,"test":false},
     {"at":[0,2,4],"name":"start","owner":"","end":5,"test":false}],"sites":[[[0,2,4],[0,3,5],[0,1,4]]]}]}),
                )?)
            }),
        }],
        |e| panic!("{e:#}"),
    );
    assert_eq!(links(root), ["process-arg argv[1]", "process-entry Widget"]);
}
