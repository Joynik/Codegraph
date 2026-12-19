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

fn web_rows(files: &[(&str, &str)]) -> Vec<Value> {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path();
    for (file, text) in files {
        fs::write(p.join(file), text).unwrap();
    }
    let out = Command::new(env!("CARGO_BIN_EXE_codegraph"))
        .current_dir(p)
        .env("HOME", p)
        .env("TMPDIR", p)
        .args(["relations", "--json", "--max-results", "500"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    serde_json::from_slice::<Value>(&out.stdout).unwrap()["rows"]
        .as_array()
        .unwrap()
        .clone()
}

#[test]
fn script_actions_keep_possible_generated_nodes_separate() {
    let rows = web_rows(&[(
        "index.html",
        r##"<style>
main > button[data-x="a"]:not(.blocked) { color:red }
main > button.new { color:blue }
main > .item { color:red }
main > span.label { color:green }
</style>
<main id="panel"><button id="go" data-x="a">OK</button></main>
<script>
const id='go';
const b=document.querySelector(`#${id}`);
const panel=document.querySelector('#'+'panel');
function save() {}
b.addEventListener('click', save);
b.style.color='green';
b.setAttribute("data-mode","dark");
b.className='new';
const item=document.createElement('em');
item.className='item';
panel.appendChild(item);
document.querySelector('.item');
panel.innerHTML='<span class="label">Text</span>';
document.querySelector(`#${unknown}`);
</script>"##,
    )]);
    let count = |k: &str| rows.iter().filter(|r| r["kind"] == k).count();
    for (kind, n) in [
        ("dom-target", 2),
        ("dom-event", 1),
        ("event-handler", 1),
        ("dom-write", 1),
        ("dom-attribute", 3),
        ("attribute-style", 1),
        ("dom-html", 1),
        ("generated-child", 2),
        ("generated-target", 1),
        ("generated-style", 2),
        ("dom-style", 1),
    ] {
        assert_eq!(count(kind), n, "{kind} {rows:?}");
    }
}

#[test]
fn framework_templates_use_their_own_styles_and_handlers() {
    for (path, text) in [
        (
            "App.jsx",
            r#"import './app.css'; function save(){} export function App(){return <main><button className="btn" onClick={save}>OK</button></main>}"#,
        ),
        (
            "App.tsx",
            r#"import './app.css'; const save=()=>{}; export function App(){return <main><button className={'btn'} onClick={save}/></main>}"#,
        ),
        (
            "App.vue",
            r#"<template><main><button class="btn" @click="save">OK</button></main></template><script setup>function save(){}</script><style scoped>main > .btn{color:red}</style>"#,
        ),
        (
            "App.svelte",
            r#"<script>function save(){}</script><main><button class="btn" on:click={save}>OK</button></main><style>main > .btn{color:red}</style>"#,
        ),
    ] {
        let rows = web_rows(&[
            (path, text),
            ("app.css", "main > .btn{color:red}"),
            ("other.css", ".btn{}"),
        ]);
        for k in ["component-style", "event-handler", "template-event"] {
            assert_eq!(
                rows.iter().filter(|r| r["kind"] == k).count(),
                1,
                "{path} {k} {rows:?}"
            );
        }
        assert!(!rows.iter().any(|r| {
            r["detail"]
                .as_str()
                .is_some_and(|s| s.starts_with("other.css:"))
        }));
    }
}

#[test]
fn structural_selectors_respect_sibling_order_and_unsupported_states() {
    let rows = web_rows(&[(
        "doc.html",
        r#"<div><b></b><i title="A B"></i><u></u></div><script>
document.querySelector('b + i[title~="B"]:nth-child(2)');
document.querySelector("b ~ :is(u,s):last-child");
document.querySelector("u + i");
document.querySelector("b:hover");
document.querySelector("i:not([title])");
</script>"#,
    )]);
    assert_eq!(
        rows.iter().filter(|r| r["kind"] == "dom-target").count(),
        2,
        "{rows:?}"
    );
}

#[test]
fn stable_aliases_resolve_events_and_reassignments_are_skipped() {
    let rows = web_rows(&[(
        "page.html",
        r#"<button></button><div></div><script>
 var save=document.querySelector("button");
 let replaced=document.querySelector("div");
 replaced=unknown;
 function act() {}
 save.addEventListener("click",act);
 save.innerHTML=getContent();
 replaced.addEventListener("input",act);
 </script>"#,
    )]);
    for k in ["dom-event", "event-handler", "dom-html"] {
        assert_eq!(
            rows.iter().filter(|r| r["kind"] == k).count(),
            1,
            "{k} {rows:?}"
        );
    }
    assert!(rows.iter().all(|r| r["symbol"] != "input"));
}

#[test]
fn one_shared_creation_links_each_host_without_repeating_its_own_writes() {
    let html = r#"<body><script src="app.js"></script><input></body>"#;
    let rows = web_rows(&[
        ("a.html", html),
        ("b.html", html),
        (
            "app.js",
            r#"
 let label=document.createElement("label");
 label.innerHTML="Title";
 document.body.insertBefore(label,document.querySelector("input"));
 "#,
        ),
    ]);
    assert_eq!(
        rows.iter()
            .filter(|r| r["kind"] == "generated-child")
            .count(),
        2,
        "{rows:?}"
    );
    assert_eq!(
        rows.iter().filter(|r| r["kind"] == "dom-html").count(),
        1,
        "{rows:?}"
    );
}

#[test]
fn large_sibling_positions_are_exact() {
    let doc = format!(
        "<ul>{}</ul><script>document.querySelector('li:last-child');</script>",
        "<li></li>".repeat(8200)
    );
    let rows = web_rows(&[("index.html", &doc)]);
    assert!(
        rows.iter().any(|r| r["kind"] == "dom-target"
            && r["detail"] == format!("index.html:1:{}", 6 + 8199 * 9))
    );
}

fn web_query(p: &std::path::Path, args: &[&str]) -> Value {
    let output = Command::new(env!("CARGO_BIN_EXE_codegraph"))
        .current_dir(p)
        .env("HOME", p)
        .env("TMPDIR", p)
        .args(args)
        .arg("--json")
        .output()
        .unwrap();
    serde_json::from_slice(&output.stdout).unwrap()
}

#[test]
fn event_handler_references_include_direct_calls() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    fs::write(
        p.join("index.html"),
        r#"<button id="b"></button><script src="app.js"></script>"#,
    )
    .unwrap();
    fs::write(p.join("app.js"),"function save(){}\nfunction run(){save()}\ndocument.querySelector('#b').addEventListener('click',save);").unwrap();
    let data = web_query(p, &["refs", "app.js:1:10"]);
    let rows = data["rows"].as_array().unwrap();
    assert!(
        rows.iter().any(|r| r["kind"] == "event-handler")
            && rows.iter().any(|r| r["site"] == "app.js:2:16"),
        "{data}"
    );
}

#[test]
fn relation_limit_resets_when_only_css_changes() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    fs::write(
        p.join("index.html"),
        format!(
            "<link rel='stylesheet' href='a.css'>{}",
            "<i class='a'></i>".repeat(100)
        ),
    )
    .unwrap();
    fs::write(p.join("a.css"), ".a{color:red}\n".repeat(83)).unwrap();
    web_query(p, &["init", "--index-only", "--no-skill"]);
    let query = || web_query(p, &["relations", "missing"]);
    let data = query();
    assert_eq!(data["status"], "error", "{data}");
    assert!(
        data["errors"][0]
            .as_str()
            .unwrap()
            .contains("relation limit")
    );
    assert_eq!(
        web_query(p, &["relations", "stylesheet"])["status"],
        "partial"
    );
    fs::write(p.join("a.css"), ".a{color:red}").unwrap();
    let data = query();
    assert_eq!(data["status"], "none", "{data}");
    let root = p.canonicalize().unwrap();
    let index = codegraph::Index::current(&root).unwrap();
    assert!(
        !index
            .graph()
            .unwrap()
            .files
            .iter()
            .any(|m| m.incomplete || m.links_incomplete)
    );
}

#[test]
fn fragment_matches_only_its_final_last_child() {
    let rows = web_rows(&[(
        "index.html",
        r##"<style>i:last-child{color:red} b:last-child{color:green}</style><main id="panel"></main><script>
const panel=document.querySelector('#panel');
panel.innerHTML='<i></i><b></b>';
</script>"##,
    )]);
    assert_eq!(
        rows.iter()
            .filter(|r| r["kind"] == "generated-style")
            .count(),
        1,
        "{rows:?}"
    );
}

#[test]
fn inner_html_replaces_static_and_prior_siblings() {
    let rows = web_rows(&[(
        "index.html",
        r##"<style>#host > span:first-child{color:red} b + span{color:blue} span + span{color:green}</style><main id="host"><b></b></main><script>
const host=document.querySelector('#host');
host.innerHTML='<span></span>';
host.innerHTML='<span></span>';
</script>"##,
    )]);
    let styles: Vec<_> = rows
        .iter()
        .filter(|r| r["kind"] == "generated-style")
        .collect();
    assert_eq!(styles.len(), 2, "{styles:?}");
    assert!(
        styles.iter().all(|r| r.to_string().contains("first-child")),
        "{styles:?}"
    );
}

#[test]
fn local_document_bindings_do_not_query_the_page() {
    for script in [
        "for(const document of frames){document.querySelector('#x')}",
        "try{}catch(document){document.querySelector('#x')}",
        "import {doc as document} from './lib.js'; document.querySelector('#x')",
        "for(let document=frame;ok();){document.querySelector('#x')}",
    ] {
        let html = format!("<div id='x'></div><script type='module'>{script}</script>");
        let rows = web_rows(&[("index.html", &html)]);
        assert!(
            !rows.iter().any(|r| r["kind"] == "dom-target"),
            "{script} {rows:?}"
        );
    }
}

#[test]
fn text_controls_feed_only_explicit_insertions() {
    let page = r##"<title>Example > title</title><p>One > two</p>
<textarea id="source"><b class="card">x</b></textarea>
<textarea id="other"><i class="unused"></i></textarea>
<section></section><style>section > .card {color:red}</style>
<script src="app.js"></script>"##;
    let script = r##"const input=document.querySelector('#source');
const host=document.querySelector('section');
const value=input.value;
host.innerHTML=value;
document.querySelector('.card');"##;
    let rows = web_rows(&[("index.html", page), ("app.js", script)]);
    for kind in [
        "fragment-source",
        "generated-child",
        "generated-style",
        "generated-target",
    ] {
        assert!(rows.iter().any(|r| r["kind"] == kind), "{kind} {rows:?}");
    }
    assert!(!rows.iter().any(|r| r["kind"] == "dom-class"
        || r["symbol"] == ".unused"
        || r["kind"] == "dom-target" && r["symbol"] == ".card"));
}

#[test]
fn web_dialects_preserve_positions_and_real_errors() {
    let d = tempfile::tempdir().unwrap();
    let root = d.path().canonicalize().unwrap();
    for (name, source) in [
        (
            "a.css",
            "@custom-variant dark (&:where([data-theme=dark] *));\n:root {--accent: red;}\n.box { *zoom: 1; }\n@counter-style stars {system: cyclic; symbols: ★ ◆;}",
        ),
        (
            "page.html",
            "<textarea><i> x => y & text </i></textarea><title>1 > 0</title><p>A > B</p><b id='ok'></b>",
        ),
        ("bad.css", ".valid { color:red; }\n.broken { color:"),
    ] {
        fs::write(root.join(name), source).unwrap();
    }
    let index = codegraph::Index::isolated(&root).unwrap();
    let g = index.graph().unwrap();
    for m in &g.files {
        assert_eq!(m.incomplete, m.path.ends_with("bad.css"), "{:?}", m.path);
        if m.path.ends_with("a.css") {
            assert!(
                m.relations
                    .iter()
                    .any(|r| r.symbol == ".box" && r.line == 3 && r.column == 2)
            );
            assert!(
                !m.relations
                    .iter()
                    .any(|r| matches!(r.symbol.as_str(), ".where" | ".root"))
            );
        }
        if m.path.ends_with("bad.css") {
            assert!(m.relations.iter().any(|r| r.symbol == ".valid"));
        }
    }
}

#[test]
fn angle_symbols_in_plain_text_do_not_start_elements() {
    let d = tempfile::tempdir().unwrap();
    fs::write(
        d.path().join("index.html"),
        "<p>Puffy Perfect -^ <-></p><p id='after'>text</p>",
    )
    .unwrap();
    let idx = codegraph::Index::isolated(&d.path().canonicalize().unwrap()).unwrap();
    let g = idx.graph().unwrap();
    assert!(!g.files[0].incomplete);
    assert!(g.files[0].relations.iter().any(|r| r.symbol == "#after"));
}

#[test]
fn variants_are_declarations_and_do_not_invent_css_classes() {
    let rows = web_rows(&[(
        "a.css",
        "/* @custom-variant fake (x); */\n@custom-variant dark (&:where(.dark *));\n.card:hover, .card:focus {color:red}",
    )]);
    assert!(
        rows.iter()
            .any(|r| r["kind"] == "css-variant" && r["symbol"] == "dark"),
        "{rows:?}"
    );
    assert_eq!(
        rows.iter().filter(|r| r["kind"] == "css-variant").count(),
        1
    );
    assert!(
        rows.iter()
            .filter(|r| r["kind"] == "selector")
            .all(|r| r["symbol"] == ".card")
    );
}

#[test]
fn changing_the_page_relinks_shared_value_reads() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    fs::write(p.join("app.js"),"const host=document.querySelector('main'); const form=document.querySelector('#source'); host.innerHTML=form.value;").unwrap();
    let rows = |page: &str| {
        fs::write(
            p.join("index.html"),
            format!(
                "<textarea id='source'>{page}</textarea><main></main><script src='app.js'></script>"
            ),
        )
        .unwrap();
        web_query(p, &["relations", "generated-child"])
    };
    let v = rows("&lt;article&gt;Text&lt;/article&gt;");
    assert!(
        v["rows"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["symbol"] == "article"),
        "{v}"
    );
    let v = rows("plain text");
    assert!(
        v["rows"]
            .as_array()
            .unwrap()
            .iter()
            .all(|r| r["kind"] != "generated-child"),
        "{v}"
    );
}
