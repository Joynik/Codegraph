use serde_json::Value;
use std::{fs, process::Command};

#[test]
fn resource_links_follow_scoped_imports_and_refresh_after_removal() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path();
    fs::create_dir(p.join("assets")).unwrap();
    fs::write(p.join("index.html"),r#"<link href="assets/a.css?v=1#x" rel="StyleSheet"><p class="one two" id="hello"></p><style>.two{display:block}</style><script src="app.js"></script>"#).unwrap();
    fs::write(p.join("app.js"), "function app(){}").unwrap();
    fs::write(
        p.join("assets/a.css"),
        r#"@import "b.css"; .one{--x:blue;color:var(--x)}"#,
    )
    .unwrap();
    fs::write(
        p.join("assets/b.css"),
        r#"@import "a.css"; #hello{display:block}"#,
    )
    .unwrap();
    fs::write(p.join("other.css"), ".one{} .two{}").unwrap();
    fs::write(p.join("remote.htm"),r#"<base href="https://example.org/"><link rel="stylesheet" href="assets/a.css"><div class="one"></div>"#).unwrap();
    let query = |args: &[&str]| {
        let out = Command::new(env!("CARGO_BIN_EXE_codegraph"))
            .current_dir(p)
            .env("HOME", p)
            .env("TMPDIR", p)
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        String::from_utf8(out.stdout).unwrap()
    };
    query(&["index"]);
    let data: Value = serde_json::from_str(&query(&["relations", "--json"])).unwrap();
    let rows = data["rows"].as_array().unwrap();
    let has = |k: &str, v: &str| rows.iter().any(|r| r["kind"] == k && r["detail"] == v);
    assert!(has("stylesheet", "assets/a.css") && has("script", "app.js"));
    assert!(has("css-import", "assets/b.css"));
    assert!(rows.iter().any(|r| r["kind"] == "property-candidate"));
    assert_eq!(
        rows.iter()
            .filter(|r| r["kind"] == "selector-candidate")
            .count(),
        3
    );
    for flags in [
        vec!["relations", "selector-candidate"],
        vec!["relations", "selector-candidate", "--json"],
    ] {
        let text = query(&flags);
        assert!(
            text.contains("assets/b.css") && !text.contains("other.css"),
            "{text}"
        );
    }
    assert!(query(&["def", "index.html:1:13"]).contains("assets/a.css:1:1"));
    assert!(query(&["refs", "assets/a.css:1:1"]).contains("index.html:1:13"));
    fs::remove_file(p.join("assets/b.css")).unwrap();
    query(&["index"]);
    assert!(!query(&["relations", "selector-candidate"]).contains("assets/b.css"));
}

#[test]
fn indexed_document_links_are_local_and_reused_offline() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path();
    fs::write(p.join("style.css"), ".item{}").unwrap();
    fs::write(
        p.join("index.html"),
        r#"<link href="style.css" rel="stylesheet">"#,
    )
    .unwrap();
    fs::write(
        p.join("settings.toml"),
        "[html]\nmode='indexed'\n[html-lsp]\nenabled=true\ncommand=['python3','server.py']",
    )
    .unwrap();
    fs::write(p.join("server.py"),r#"
import sys,json
open('launches','a').write('x')
while True:
 line=sys.stdin.buffer.readline()
 if not line: break
 size=int(line.split(b':')[1])
 while sys.stdin.buffer.readline().strip(): pass
 msg=json.loads(sys.stdin.buffer.read(size))
 if 'id' not in msg:continue
 result=None
 if msg['method']=='initialize':
  result={'capabilities':{'documentLinkProvider':{}}}
 if msg['method']=='textDocument/documentLink':
  uri=msg['params']['textDocument']['uri']
  result=[{'range':{'start':{'line':0,'character':12}},'target':uri.replace('index.html',v)} for v in ['style.css','absent.css','../outside.css']]
 b=json.dumps(dict(id=msg['id'],jsonrpc='2.0',result=result)).encode()
 sys.stdout.buffer.write(f'Content-Length: {len(b)}\r\n\r\n'.encode()+b);sys.stdout.buffer.flush()
"#).unwrap();
    let run = |args: &[&str]| {
        let out = Command::new(env!("CARGO_BIN_EXE_codegraph"))
            .current_dir(p)
            .env("HOME", p)
            .env("TMPDIR", p)
            .args(["--config", "settings.toml"])
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        String::from_utf8(out.stdout).unwrap()
    };
    run(&["index"]);
    let data: Value = serde_json::from_str(&run(&["relations", "lsp-link", "--json"])).unwrap();
    assert_eq!(data["rows"].as_array().unwrap().len(), 1);
    assert_eq!(data["rows"][0]["detail"], "style.css:1:1");
    assert!(run(&["def", "index.html:1:13"]).contains("style.css:1:1"));
    assert_eq!(fs::read_to_string(p.join("launches")).unwrap(), "x");
}

#[test]
fn document_queries_link_to_scoped_css_and_drop_stale_edges() {
    let tmp = tempfile::tempdir().unwrap();
    let p = tmp.path();
    let run = |args: &[&str]| {
        let out = Command::new(env!("CARGO_BIN_EXE_codegraph"))
            .current_dir(p)
            .env("HOME", p)
            .env("TMPDIR", p)
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        String::from_utf8(out.stdout).unwrap()
    };
    fs::write(
        p.join("index.html"),
        r#"<script type="module" src="app.js"></script>
<link rel="stylesheet" href="main.css">
<main><button id="save" class="btn">Go</button><button class="btn"></button></main>
<script>document.querySelectorAll('main > button.btn')</script>
<script type="application/json">document.querySelector("main")</script>
<script>document.querySelector('button.btn')</script>"#,
    )
    .unwrap();
    fs::write(
        p.join("other.html"),
        r#"<button id="save"></button><style>#save{color:red}</style>"#,
    )
    .unwrap();
    fs::write(p.join("app.js"), "import './ui.js';").unwrap();
    fs::write(
        p.join("ui.js"),
        r#"const button=document.getElementById('save');
button.classList.toggle('active');
function ignored(document){document.querySelector('main')}
document.querySelector(name);
other.querySelector('button');"#,
    )
    .unwrap();
    fs::write(
        p.join("main.css"),
        r#"@import "more.css"; main .btn {color:red} aside .btn {color:blue}"#,
    )
    .unwrap();
    fs::write(
        p.join("more.css"),
        "button.active{color:blue} #save{display:block}",
    )
    .unwrap();
    run(&["index"]);
    let rows = |kind: &str| -> Vec<Value> {
        let value: Value = serde_json::from_str(&run(&["relations", kind, "--json"])).unwrap();
        value["rows"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|r| r["kind"] == kind)
            .cloned()
            .collect()
    };
    let targets = rows("dom-target");
    assert_eq!(targets.len(), 4, "{targets:?}");
    assert!(
        targets
            .iter()
            .all(|r| r["detail"].as_str().unwrap().starts_with("index.html:3:"))
    );
    assert!(run(&["def", "ui.js:1:14"]).contains("index.html:3:8"));
    assert!(run(&["refs", "index.html:3:8"]).contains("ui.js:1:14"));
    assert_eq!(rows("class-change").len(), 1);
    assert_eq!(rows("class-style").len(), 1);
    let styles = rows("dom-style");
    assert_eq!(styles.len(), 3, "{styles:?}");
    assert!(styles.iter().all(|r| r["symbol"] != "aside .btn"));
    fs::write(p.join("app.js"), "").unwrap();
    run(&["index"]);
    assert_eq!(rows("dom-target").len(), 3);
    assert!(rows("class-style").is_empty());
    fs::write(p.join("main.css"), "").unwrap();
    run(&["index"]);
    assert!(rows("dom-style").is_empty());
}

#[test]
fn shared_scripts_resolve_per_page_and_ignore_inert_code() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    for (page, class) in [("first", "first"), ("second", "second")] {
        fs::write(
            root.join(format!("{page}.html")),
            format!(
                r#"<script src="shared.js">document.querySelector("main")</script>
<template><i class="target"></i></template>
<main><div><div><i class="target {class}"></i></div></div></main>
<style>.{class} {{display:block}} aside .target{{color:red}}</style>"#
            ),
        )
        .unwrap();
    }
    fs::write(root.join("shared.js"),"document.querySelectorAll('script');\ndocument.querySelector('main > div .target');\ndocument.querySelector('.target:hover');").unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_codegraph"))
        .current_dir(root)
        .env("HOME", root)
        .env("TMPDIR", root)
        .args(["relations", "--json"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let data: Value = serde_json::from_slice(&out.stdout).unwrap();
    let rows = data["rows"].as_array().unwrap();
    let targets: Vec<_> = rows.iter().filter(|r| r["kind"] == "dom-target").collect();
    assert_eq!(targets.len(), 4, "{targets:?}");
    assert!(
        targets
            .iter()
            .all(|r| r["site"].as_str().unwrap().starts_with("shared.js:"))
    );
    let styles: Vec<_> = rows.iter().filter(|r| r["kind"] == "dom-style").collect();
    assert_eq!(styles.len(), 2);
    for r in styles {
        let page = r["site"].as_str().unwrap().split('.').next().unwrap();
        assert_eq!(r["symbol"], format!(".{page}"));
        assert!(r["detail"].as_str().unwrap().starts_with(page));
    }
}
