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
