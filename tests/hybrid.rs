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
            "analysis.rust.mode='dynamic'\nrust-lsp.enabled=true\nanalysis.python.mode='dynamic'\npython-lsp.enabled=true\nanalysis.typescript.mode='dynamic'\njavascript-lsp.enabled=true\nrust=['./missing-lsp']\npython=['./missing-lsp']\ntypescript=['./missing-lsp']\n",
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
            .env("HOME", self.0.path())
            .env("TMPDIR", self.0.path())
            .args(args)
            .output()
            .unwrap()
    }
    fn build(&self) {
        let o = self.run(env!("CARGO_BIN_EXE_codegraph"), &["index"]);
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
fn unresolved_receiver_uses_lsp_and_duplicate_definition_requests_location() {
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
        String::from_utf8_lossy(&unresolved.stdout).contains("static analysis incomplete"),
        "{unresolved:?}"
    );
    f.write("use.rs", "fn save(){}");
    f.build();
    let duplicate = f.query(&["callers", "save"]);
    assert!(
        String::from_utf8_lossy(&duplicate.stdout).contains("ambiguous Rust function"),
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

#[test]
fn grouped_rust_imports_follow_public_renames_and_async_methods() {
    let f = Fixture::new();
    f.write("src/data.rs", "pub async fn save(){} pub fn load(){}");
    f.write("src/api.rs", "pub use crate::data::{save as store, load};");
    f.write("src/lib.rs", "use crate::api::{store as persist, load}; struct App; impl App { async fn run(&self){ persist().await; load(); }}");
    f.build();
    let r = f.rows(&["callees", "App.run"]);
    assert_eq!(r["rows"][0]["symbol"], "save");
    assert_eq!(r["rows"][1]["symbol"], "load");
}

#[test]
fn typescript_barrels_default_exports_and_namespace_calls_relink() {
    let f = Fixture::new();
    f.write(
        "data.ts",
        "export function save(){} export default function read(){}",
    );
    f.write("api.ts", "export { save as store } from './data';");
    f.write("ui.ts","import * as api from './api'; import load from './data'; export async function run(){await api.store(); load()}");
    f.build();
    let r = f.rows(&["callees", "run"]);
    assert_eq!(r["rows"][0]["symbol"], "save");
    assert_eq!(r["rows"][1]["symbol"], "read");
    f.write("api.ts", "export { store } from './loop';");
    f.write("loop.ts", "export { store } from './api';");
    f.build();
    assert!(!f.query(&["callees", "run"]).status.success());
}

#[test]
fn inherited_methods_prefer_overrides_and_explicit_super() {
    let f = Fixture::new();
    f.write("ui.ts","class Base { save(){} } class Panel extends Base { save(){super.save()} run(){this.save()} } class Other extends Base { apply(){this.save()} }");
    f.build();
    let r = f.rows(&["callees", "Panel.run"]);
    assert_eq!(r["rows"][0]["symbol"], "Panel.save");
    assert_eq!(r["rows"][1]["symbol"], "Base.save");
    assert_eq!(
        f.rows(&["callees", "Other.apply"])["rows"][0]["symbol"],
        "Base.save"
    );
}

#[test]
fn callback_candidates_require_opt_in_and_never_expand() {
    let f = Fixture::new();
    f.write("ui.tsx","function save(){} function run(){save()} function Panel(){return <button onClick={save}/>} function Screen(){return <Panel/>}");
    f.build();
    assert_eq!(
        f.rows(&["callers", "save"])["rows"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    let r = f.rows(&["callers", "save", "--include-possible"]);
    assert_eq!(r["rows"].as_array().unwrap().len(), 2);
    assert_eq!(r["rows"][1]["kind"], "callback?graph");
    assert_eq!(r["rows"][1]["symbol"], "Panel");
}

#[test]
fn named_hook_and_field_arrows_keep_their_owners() {
    let f = Fixture::new();
    f.write("ui.ts","import {useCallback as memo} from 'react'; function save(){} class Panel { click = () => save() } function View(){const submit = memo(() => save(), []); submit()}");
    f.build();
    let r = f.rows(&["callers", "save"]);
    let names: Vec<_> = r["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["symbol"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["Panel.click", "View.submit", "View"]);
}

#[test]
fn selective_resolution_keeps_graph_edges_and_invalidates_after_an_edit() {
    let f = Fixture::new();
    f.write(
        "config.toml",
        "analysis.typescript.mode='dynamic'\njavascript-lsp.enabled=true\ntypescript=['python3','peer.py']",
    );
    f.write(
        "peer.py",
        r#"import json,sys
from pathlib import Path
stream=sys.stdin.buffer
while line:=stream.readline():
    length=int(line.split(b':')[1])
    assert stream.readline()==b'\r\n'
    r=json.loads(stream.read(length))
    if 'id' not in r: continue
    if r['method']=='initialize':
        result={'capabilities':{'definitionProvider':True}}
    elif r['method']=='textDocument/definition':
        p=r['params']
        assert p['position']=={'line':2,'character':32},p
        with open('probes','a') as log: print('resolve',file=log)
        pos={'line':0,'character':10}
        result=[{'uri':p['textDocument']['uri'],'range':{'start':pos,'end':pos}}]
    else:
        result=None
    body=json.dumps({'jsonrpc':'2.0','id':r['id'],'result':result}).encode()
    sys.stdout.buffer.write(f'Content-Length: {len(body)}\r\n\r\n'.encode()+body)
    sys.stdout.buffer.flush()
"#,
    );
    let source = "class A { save(){} }\nfunction persist(){new A().save()}\nfunction run(a:T){ persist(); a.save() }";
    f.write("app.ts", source);
    f.build();
    let query = [
        "callees",
        "run",
        "--depth",
        "1",
        "--idle",
        "2",
        "--context",
        "1",
    ];
    for _ in 0..2 {
        let r = f.rows(&query);
        assert_eq!(r["rows"][0]["kind"], "1→graph");
        assert_eq!(r["rows"][1]["kind"], "1→lspgraph");
        assert_eq!(r["rows"][1]["symbol"], "A.save");
        assert!(
            r["context"]["app.ts"]["3"]
                .as_str()
                .unwrap()
                .contains("a.save")
        );
    }
    let calls = f.0.path().join("probes");
    assert_eq!(fs::read_to_string(&calls).unwrap(), "resolve\n");
    f.write("app.ts", &format!("{source}\n// new revision"));
    f.build();
    f.rows(&query);
    assert_eq!(fs::read_to_string(&calls).unwrap(), "resolve\nresolve\n");
}

#[test]
fn compact_groups_call_sites_keeps_markers_and_focuses_context() {
    let f = Fixture::new();
    f.write("src/operations.ts","function persist(){}\nfunction first(){persist();persist()}\n\n\nfunction second(){persist()}\n");
    f.build();
    let run = |opts: &[&str]| {
        let mut args = vec![
            "callers",
            "persist",
            "--depth",
            "1",
            "--config",
            "config.toml",
        ];
        args.extend(opts);
        f.run(env!("CARGO_BIN_EXE_codegraph"), &args)
    };
    let full = run(&[]);
    let short = run(&["--compact"]);
    assert!(short.status.success(), "{short:?}");
    assert!(short.stdout.len() < full.stdout.len());
    let text = String::from_utf8(short.stdout).unwrap();
    for token in [
        "src/operations.ts",
        "1←g",
        "first",
        "second",
        "2:18",
        "2:28",
        "5:19",
    ] {
        assert!(text.contains(token), "{text}");
    }
    let focused = run(&["--compact", "--focus", "second", "--context", "1"]);
    let text = String::from_utf8(focused.stdout).unwrap();
    assert!(
        text.contains("function second") && !text.contains("function first"),
        "{text}"
    );
    assert!(text.contains("first"));
    assert_eq!(run(&["--json", "--compact"]).status.code(), Some(2));
}

#[test]
fn compact_budget_retains_ipc_and_reports_omissions() {
    let f = Fixture::new();
    f.write("src-tauri/src/main.rs","#[tauri::command]\nfn fetch(){}\nfn main(){app.invoke_handler(tauri::generate_handler![fetch]);}");
    f.write(
        "app.ts",
        "import {invoke} from '@tauri-apps/api/core'; export function request(){invoke('fetch')}",
    );
    let callers = (0..22)
        .map(|i| format!("fn caller_{i}(){{ request(); }}\n"))
        .collect::<String>();
    f.write(
        "extra.ts",
        &format!(
            "import {{request}} from './app'; {}",
            callers.replace("fn ", "function ")
        ),
    );
    f.build();
    let o = f.run(
        env!("CARGO_BIN_EXE_codegraph"),
        &[
            "impact",
            "fetch",
            "--config",
            "config.toml",
            "--compact",
            "--max-tokens",
            "65",
        ],
    );
    assert_eq!(o.status.code(), Some(2), "{o:?}");
    let text = String::from_utf8(o.stdout).unwrap();
    assert!(
        text.len() <= 195 && text.contains("←ipc") && text.contains("omitted"),
        "{text}"
    );
}

#[test]
fn trait_declaration_is_distinct_from_implementation_and_dispatch_is_optional() {
    let f = Fixture::new();
    f.write(
        "config.toml",
        "analysis.rust.mode='dynamic'\nrust-lsp.enabled=true\nrust=['python3','.contracts.py']",
    );
    f.write(
        "lib.rs",
        "trait Store {fn save(&self);}\nstruct Db;\nimpl Store for Db {fn save(&self){}}",
    );
    f.write(
        ".contracts.py",
        r#"import json,sys
from pathlib import Path
uri=Path('lib.rs').resolve().as_uri()
def span(line,ch):
    p={'line':line,'character':ch}
    return {'start':p,'end':p}
def owner(name,line,ch):
    return {'name':name,'children':[{'name':'save','selectionRange':span(line,ch)}]}
stream=sys.stdin.buffer
while header:=stream.readline():
    n=int(header.split(b':')[1])
    assert stream.readline()==b'\r\n'
    req=json.loads(stream.read(n))
    if req.get('method')=='initialized':
        body=json.dumps({'jsonrpc':'2.0','method':'experimental/serverStatus','params':{'quiescent':True}}).encode()
        sys.stdout.buffer.write(f'Content-Length: {len(body)}\r\n\r\n'.encode()+body)
        sys.stdout.buffer.flush()
    if 'id' not in req:continue
    method=req['method']
    if method=='initialize':
        result={'capabilities':{'implementationProvider':True,'callHierarchyProvider':True}}
    elif method=='textDocument/documentSymbol':
        result=[owner('Store',0,16),owner('impl Store for Db',2,22)]
    elif method=='textDocument/references' and req['params']['position']==span(0,16)['start']:
        result=[{'uri':uri,'range':span(2,22)}]
    elif method=='textDocument/implementation':
        assert req['params']['position']==span(0,16)['start']
        result=[{'uri':uri,'range':span(2,22)}]
    elif method=='textDocument/prepareCallHierarchy':
        pos=req['params']['position']
        result=[{'name':'save','uri':uri,'selectionRange':{'start':pos,'end':pos}}]
    else:result=[]
    body=json.dumps({'jsonrpc':'2.0','id':req['id'],'result':result}).encode()
    sys.stdout.buffer.write(f'Content-Length: {len(body)}\r\n\r\n'.encode()+body)
    sys.stdout.buffer.flush()
"#,
    );
    let r = f.rows(&["impact", "Store.save", "--include-possible"]);
    assert_eq!(r["rows"][0]["site"], "lib.rs:1:17");
    assert_eq!(r["rows"][1]["site"], "lib.rs:3:23");
    assert_eq!(r["rows"][1]["kind"], "impl?");
    assert_eq!(r["rows"].as_array().unwrap().len(), 2);
    assert_eq!(f.rows(&["impact", "Store.save"])["rows"][1]["kind"], "ref");
    assert_eq!(
        f.rows(&["impact", "Db.save"])["rows"][0]["site"],
        "lib.rs:3:23"
    );
}

#[test]
fn compact_impact_separates_sibling_callers_from_repeated_sites() {
    let f = Fixture::new();
    f.write("src/lib.ts", "function save(){}\nfunction sync(){save()}\nfunction load(){sync()}\nfunction edit(){sync();sync()}\n");
    f.build();
    let out = f.run(
        env!("CARGO_BIN_EXE_codegraph"),
        &[
            "impact",
            "save",
            "--depth",
            "2",
            "--compact",
            "--config",
            "config.toml",
        ],
    );
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(out.status.success(), "{text} {:?}", out.stderr);
    assert!(
        text.lines().any(|line| line.contains("sync ")
            && line.contains("load 3:17")
            && line.contains(" | edit 4:17")
            && line.contains(",4:24")),
        "{text}"
    );
}

#[test]
fn rust_attributes_keep_production_callers_visible() {
    let f = Fixture::new();
    f.write("lib.rs","fn leaf(){}\n#[cfg(not(test))]\nfn prod(){leaf()}\n#[doc=\"test case\"]\nfn normal(){leaf()}\n#[test]\n#[ignore]\nfn example(){leaf()}\n#[tokio::test]\nasync fn another(){leaf()}");
    f.build();
    let result = f.rows(&["callers", "leaf", "--depth", "1"]);
    let names: Vec<_> = result["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["symbol"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["prod", "normal"]);
    assert_eq!(result["tests"]["leaf"], 2);
}

#[test]
fn rust_lsp_excludes_only_calls_inside_the_test_module() {
    let f = Fixture::new();
    f.write(
        "config.toml",
        &format!(
            "analysis.rust.mode='dynamic'\nrust-lsp.enabled=true\nrust=['python3','{}/tests/scope_peer.py']",
            env!("CARGO_MANIFEST_DIR")
        ),
    );
    f.write(
        "lib.rs",
        "fn leaf(){}\nmod tests {\n fn check(){super::leaf()}\n}\nfn prod(){leaf()}",
    );
    let result = f.rows(&["callers", "lib.rs:1:4", "--depth", "1", "--no-index"]);
    assert_eq!(result["rows"][0]["symbol"], "prod");
    assert_eq!(result["tests"]["lib.rs:1:4"], 1);
}
