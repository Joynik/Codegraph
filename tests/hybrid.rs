use serde_json::Value;
use std::{
    fs,
    process::{Command, Output},
};
use tempfile::TempDir;

struct Fixture(TempDir);
impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let fixture = Self(temp);
        fixture.write(
            "config.toml",
            "rust=['./missing-lsp']\npython=['./missing-lsp']\ntypescript=['./missing-lsp']\n",
        );
        fixture
    }
    fn write(&self, file: &str, text: &str) {
        let p = self.0.path().join(file);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, text).unwrap()
    }
    fn run(&self, bin: &str, args: &[&str]) -> Output {
        Command::new(bin)
            .current_dir(self.0.path())
            .env("TMPDIR", self.0.path())
            .args(args)
            .output()
            .unwrap()
    }
    fn build(&self) {
        let o = self.run(env!("CARGO_BIN_EXE_codegraph-index"), &[]);
        assert!(o.status.success(), "{o:?}");
    }
    fn query(&self, args: &[&str]) -> Output {
        let mut cmd = vec!["--json", "--config", "config.toml"];
        cmd.extend_from_slice(args);
        self.run(env!("CARGO_BIN_EXE_codegraph"), &cmd)
    }
    fn rows(&self, args: &[&str]) -> Value {
        let o = self.query(args);
        assert!(o.status.success(), "{o:?}");
        serde_json::from_slice(&o.stdout).unwrap()
    }
}

#[test]
fn local_calls_use_the_index_across_languages_without_joining_names() {
    let f = Fixture::new();
    f.write("lib.rs", "fn save() {}\nfn persist() { save(); }");
    f.write("ui.ts", "function save() {}\nfunction click(){ save() }");
    f.write("model.py", "def save(): pass\ndef commit(): save()");
    f.build();
    for (lang, caller) in [
        ("rust", "persist"),
        ("typescript", "click"),
        ("python", "commit"),
    ] {
        let r = f.rows(&["impact", "save", "--lang", lang, "--context", "1"]);
        assert_eq!(r["rows"].as_array().unwrap().len(), 2);
        assert_eq!(r["rows"][1]["symbol"], caller);
        assert_eq!(r["rows"][1]["kind"], "1←graph");
        assert_eq!(r["context"].as_object().unwrap().len(), 1);
        assert_eq!(f.rows(&["callees", caller])["rows"][0]["symbol"], "save");
    }
}

#[test]
fn follows_tauri_into_import_alias_and_jsx_with_correct_depth() {
    let f = Fixture::new();
    f.write(
        "src-tauri/src/main.rs",
        r#"
#[tauri::command] fn fetch() {}
fn main(){app.invoke_handler(tauri::generate_handler![fetch]);}"#,
    );
    f.write(
        "src/api.ts",
        r#"import {invoke} from "@tauri-apps/api/core";
export const fetchData = () => invoke("fetch");"#,
    );
    f.write(
        "src/View.tsx",
        r#"import {fetchData as request} from "./api";
function Panel(){ request(); return <div/>; }
export function Screen(){return <Panel/>;}"#,
    );
    f.write(
        "src/other.ts",
        "function other(request:Function){ request(); }",
    );
    f.build();
    let short = f.rows(&["callers", "fetch", "--depth", "1"]);
    assert_eq!(short["rows"].as_array().unwrap().len(), 1);
    let r = f.rows(&["callers", "fetch", "--depth", "3", "--context", "1"]);
    assert_eq!(r["rows"][0]["kind"], "1←ipc");
    assert_eq!(r["rows"][1]["symbol"], "Panel");
    assert_eq!(r["rows"][2]["symbol"], "Screen");
    assert_eq!(r["rows"][2]["detail"], "renders Panel depth-limit");
    assert_eq!(r["rows"].as_array().unwrap().len(), 3);
    assert!(
        r["context"]["src/View.tsx"]["2"]
            .as_str()
            .unwrap()
            .contains("request()")
    );
}

#[test]
fn edits_relink_unchanged_importers_without_stale_ids() {
    let f = Fixture::new();
    f.write("pkg/tool.py", "def lookup(): pass");
    f.write(
        "pkg/client.py",
        "from .tool import lookup as get\ndef client(): get()",
    );
    f.build();
    assert_eq!(
        f.rows(&["callers", "lookup"])["rows"][0]["symbol"],
        "client"
    );
    f.write("a.py", "def unrelated(): pass");
    f.write("pkg/tool.py", "def before(): pass\ndef lookup(): pass");
    f.build();
    assert_eq!(
        f.rows(&["callees", "client"])["rows"][0]["symbol"],
        "lookup"
    );
    f.write("pkg/tool.py", "def removed(): pass");
    f.build();
    assert!(!f.query(&["callees", "client"]).status.success());
}

#[test]
fn an_unresolved_receiver_or_duplicate_definition_falls_back_to_lsp() {
    let f = Fixture::new();
    f.write(
        "store.rs",
        "struct S; impl S { fn save(&self){} fn flush(&self){self.save()} }",
    );
    f.build();
    assert_eq!(
        f.rows(&["callers", "S.save"])["rows"][0]["symbol"],
        "S.flush"
    );
    f.write("use.rs", "fn external(s:S){s.save()}");
    f.build();
    let unresolved = f.query(&["callers", "S.save"]);
    assert!(
        String::from_utf8_lossy(&unresolved.stdout).contains("missing-lsp"),
        "{unresolved:?}"
    );
    f.write("use.rs", "fn save(){}");
    f.build();
    let duplicate = f.query(&["callers", "save"]);
    assert!(
        String::from_utf8_lossy(&duplicate.stdout).contains("missing-lsp"),
        "{duplicate:?}"
    );
}
#[test]
fn recursion_is_bounded_and_output_limits_remain_visible() {
    let f = Fixture::new();
    f.write(
        "a.js",
        "function left(){right()}\nfunction right(){left()}\nfunction enter(){left()}",
    );
    f.build();
    let rows = f.rows(&["callers", "left", "--depth", "16"]);
    assert_eq!(rows["rows"].as_array().unwrap().len(), 3);
    let short = f.query(&["callers", "left", "--max-results", "1"]);
    assert_eq!(short.status.code(), Some(2));
    let json: Value = serde_json::from_slice(&short.stdout).unwrap();
    assert!(json["omitted"].as_u64().unwrap() > 0);
}

#[test]
fn rust_module_import_and_qualified_calls_are_crate_local() {
    let f = Fixture::new();
    f.write(
        "src/lib.rs",
        "use crate::store::write as persist;\nfn flush(){persist();crate::store::write();}",
    );
    f.write("src/store.rs", "pub fn write() {}");
    f.write("other/src/store.rs", "pub fn write() {}");
    f.build();
    let rows = f.rows(&["callees", "flush", "--depth", "1"]);
    let calls = rows["rows"].as_array().unwrap();
    assert_eq!(calls.len(), 2);
    assert!(calls.iter().all(|r| r["symbol"] == "write"));
}
