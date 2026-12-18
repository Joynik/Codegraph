use serde_json::Value;
use std::{fs, path::Path, process::Command};

fn run(root: &Path, args: &[&str]) -> Value {
    let output = Command::new(env!("CARGO_BIN_EXE_codegraph"))
        .current_dir(root)
        .env("HOME", root)
        .env("TMPDIR", root)
        .args(args)
        .arg("--json")
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    serde_json::from_slice(&output.stdout).unwrap()
}
fn peer() -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    fs::write(p.join("config.toml"), "python=['python3','peer.txt']").unwrap();
    fs::write(
        p.join("app.py"),
        "def emit(): pass\ndef send():\n    emit()\n    emit()\n",
    )
    .unwrap();
    fs::write(p.join("peer.txt"),r#"import sys,json
s=sys.stdin.buffer
while h:=s.readline():
 n=int(h.split(b':')[1]);s.readline();q=json.loads(s.read(n));m=q['method']
 with open('events','a') as f: print(m,file=f)
 if m=='exit':break
 if 'id' not in q:continue
 p=q.get('params') or {}
 def span(l):
  a=dict(line=l,character=4)
  return dict(start=a,end=a)
 def item(l):
  return dict(uri=p['textDocument']['uri'],name=['emit','send'][l],kind=12,range=span(l),selectionRange=span(l))
 r=[]
 if m=='initialize':r={'capabilities':{'definitionProvider':True,'referencesProvider':True,'callHierarchyProvider':True}}
 if m=='textDocument/definition':r=[item(0)]
 if m=='textDocument/references' and p['position']['line']==0:r=[dict(uri=p['textDocument']['uri'],range=span(i)) for i in (2,3)]
 if m=='textDocument/prepareCallHierarchy':r=[item(1)]
 if m=='callHierarchy/outgoingCalls':
  t=dict(p['item'],name='emit',selectionRange=span(0))
  r=[dict(to=t,fromRanges=[span(2),span(2),span(3)]),dict(to=t,fromRanges=[span(2)])]
 b=json.dumps(dict(jsonrpc='2.0',id=q['id'],result=r)).encode()
 sys.stdout.buffer.write(f'Content-Length: {len(b)}\r\n\r\n'.encode()+b);sys.stdout.buffer.flush()
"#).unwrap();
    d
}
#[test]
fn duplicate_ranges_keep_distinct_calls() {
    let d = peer();
    let a = run(
        d.path(),
        &[
            "callees",
            "app.py:2:5",
            "--depth",
            "1",
            "--no-index",
            "--config",
            "config.toml",
        ],
    );
    let rows = a["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 2, "{a}");
    assert_eq!(rows[0]["site"], "app.py:3:5");
    assert_eq!(rows[1]["site"], "app.py:4:5");
}

fn configured(p: &Path, args: &[&str]) -> Value {
    let mut a = vec!["--config", "config.toml"];
    a.extend(args);
    run(p, &a)
}
#[test]
fn python_semantics_answer_without_live_server() {
    let d = peer();
    let p = d.path();
    index(p);
    let status = configured(p, &["index", "--status"]);
    let lang = &status["languages"]["python"];
    assert_eq!(lang["state"], "current", "{status}");
    assert_eq!(lang["confirmed_calls"], 2);
    let events = fs::read(p.join("events")).unwrap();
    for (cmd, name, needle) in [
        ("def", "emit", "app.py:1:5"),
        ("refs", "emit", "app.py:4:5"),
        ("impact", "emit", "send"),
        ("callers", "emit", "send"),
        ("callees", "send", "emit"),
    ] {
        let data = configured(p, &[cmd, name]);
        assert!(data["rows"].to_string().contains(needle), "{data}");
    }
    assert_eq!(fs::read(p.join("events")).unwrap(), events);
}
fn index(p: &Path) {
    let o = Command::new(env!("CARGO_BIN_EXE_codegraph"))
        .current_dir(p)
        .env("HOME", p)
        .env("TMPDIR", p)
        .args(["index", "--config", "config.toml"])
        .output()
        .unwrap();
    assert!(o.status.success(), "{o:?}");
}

fn targets(root: &Path, function: &str) -> Vec<Option<String>> {
    let index = codegraph::Index::isolated(&root.canonicalize().unwrap()).unwrap();
    let graph = index.graph().unwrap();
    let f = graph
        .definitions()
        .find(|(_, f)| f.label() == function)
        .unwrap()
        .1;
    f.calls
        .iter()
        .map(|c| c.to.map(|id| graph.function(id).label()))
        .collect()
}
#[test]
fn module_aliases_package_exports_and_cycles() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    fs::create_dir_all(p.join("src/pkg")).unwrap();
    fs::write(p.join("src/pkg/core.py"), "def save(): pass").unwrap();
    fs::write(
        p.join("src/pkg/__init__.py"),
        "from .core import save as publish\nfrom pkg import cycle",
    )
    .unwrap();
    fs::write(p.join("app.py"),"import pkg.core as db\nfrom pkg import publish as post, cycle\nimport pkg.core\ndef run():\n db.save()\n post()\n pkg.core.save()\n cycle()\ndef shadow(db): db.save()").unwrap();
    assert_eq!(
        targets(p, "run"),
        [
            Some("save".into()),
            Some("save".into()),
            Some("save".into()),
            None
        ]
    );
    assert_eq!(targets(p, "shadow"), [None]);
}

#[test]
fn class_and_instance_receivers_respect_reassignments() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    fs::write(
        p.join("app.py"),
        r#"class Parent:
    def save(self): pass
class Child(Parent):
    def invoke(self):
        self.save()
        super().save()
    @classmethod
    def build(cls): cls.save()
def dispatch():
    instance = Child()
    instance.save()
    Child().save()
    Child.build()
def ambiguous():
    obj = Child()
    obj = other
    obj.save()
"#,
    )
    .unwrap();
    let saved = Some("Parent.save".to_owned());
    assert_eq!(targets(p, "Child.build"), [saved]);
    assert_eq!(targets(p, "Child.invoke").into_iter().flatten().count(), 2);
    assert_eq!(
        targets(p, "dispatch")
            .into_iter()
            .flatten()
            .collect::<Vec<_>>(),
        ["Parent.save", "Parent.save", "Child.build"]
    );
    assert!(targets(p, "ambiguous").iter().all(Option::is_none));
}

#[test]
fn decorators_await_and_deferred_callbacks_have_separate_roles() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    fs::write(
        p.join("app.py"),
        r#"def handler(): pass
def wrap(f): return f
async def fetch(): pass
convert = lambda: handler()
@wrap
async def consume():
    await fetch()
    register(handler)
    register(callback=handler)
    register(lambda: handler())
"#,
    )
    .unwrap();
    let index = codegraph::Index::isolated(&p.canonicalize().unwrap()).unwrap();
    let g = index.graph().unwrap();
    let f = g
        .definitions()
        .find(|(_, f)| f.name == "consume")
        .unwrap()
        .1;
    assert_eq!(
        f.calls
            .iter()
            .filter(|c| c.callback && c.to.is_some() && c.name == "handler")
            .count(),
        3
    );
    assert!(
        f.calls
            .iter()
            .any(|c| !c.callback && c.name == "fetch" && c.to.is_some())
    );
    assert!(!f.calls.iter().any(|c| !c.callback && c.name == "handler"));
    assert_eq!(targets(p, "convert"), [Some("handler".into())]);
    for (kind, detail) in [("decorator", "wrap"), ("await", "fetch")] {
        let report = run(p, &["relations", kind, "--safe"]);
        assert!(
            report["rows"]
                .as_array()
                .unwrap()
                .iter()
                .any(|r| r["symbol"] == "consume" && r["detail"] == detail),
            "{report}"
        );
    }
}

#[test]
fn python_effects_follow_import_aliases_without_argument_values() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    fs::write(
        p.join("app.py"),
        r#"from pathlib import Path
import httpx as web
from subprocess import check_output as invoke
def update(cursor):
    Path('secret').write_text('secret')
    Path('secret').read_bytes()
    Path('secret').unlink()
    web.patch('secret')
    cursor.executemany('secret', [])
    invoke(['secret'])
    config.get('secret')
    open('secret', mode='w')
"#,
    )
    .unwrap();
    let graph = codegraph::Index::isolated(&p.canonicalize().unwrap()).unwrap();
    let f = graph
        .graph()
        .unwrap()
        .definitions()
        .find(|(_, f)| f.name == "update")
        .unwrap()
        .1;
    let effects: Vec<_> = f
        .calls
        .iter()
        .filter_map(|c| c.effect.map(|e| format!("{e:?}")))
        .collect();
    assert_eq!(
        effects,
        [
            "Write", "Read", "Delete", "Network", "Database", "Process", "Write"
        ]
    );
    let out = Command::new(env!("CARGO_BIN_EXE_codegraph"))
        .current_dir(p)
        .env("HOME", p)
        .env("TMPDIR", p)
        .args(["impact", "update", "--safe", "--effects", "--json"])
        .output()
        .unwrap();
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(
        text.contains("network?effectgraph") && !text.contains("secret"),
        "{text}"
    );
}

#[test]
fn dependency_and_environment_changes_invalidate_offline_python() {
    let d = peer();
    let p = d.path();
    let site = p.join(".venv/lib/python3.13/site-packages");
    fs::create_dir_all(&site).unwrap();
    fs::write(p.join(".venv/pyvenv.cfg"), "version=3.13").unwrap();
    let current =
        || configured(p, &["index", "--status"])["languages"]["python"]["state"] == "current";
    index(p);
    assert!(current());
    fs::create_dir(site.join("example-1.dist-info")).unwrap();
    assert!(!current(), "installed package must invalidate the layer");
    index(p);
    assert!(current());
    fs::write(p.join("uv.lock"), "version = 1").unwrap();
    assert!(!current(), "a new lock file invalidates the layer");
    index(p);
    assert!(current());
    fs::write(p.join("uv.lock"), "version = 2").unwrap();
    assert!(!current());
}

#[test]
fn missing_references_are_completed_from_confirmed_definitions() {
    let d = peer();
    let p = d.path();
    fs::write(
        p.join("app.py"),
        "def emit(): pass\ndef send():\n    emit()\n    emit()\n    emit()\n",
    )
    .unwrap();
    index(p);
    let a = configured(p, &["refs", "emit"]);
    let rows = a["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 3, "{a}");
    assert!(rows.iter().any(|r| r["site"] == "app.py:5:5"));
}

#[test]
fn diamond_prefers_override_before_shared_ancestor() {
    let d = tempfile::tempdir().unwrap();
    fs::write(
        d.path().join("app.py"),
        r#"class A:
    def pick(self): pass
class B(A): pass
class C(A):
    def pick(self): pass
class D(B, C):
    def run(self): self.pick()
"#,
    )
    .unwrap();
    assert_eq!(targets(d.path(), "D.run"), [Some("C.pick".into())]);
}

#[test]
fn shadowed_constructor_never_links_to_module_class() {
    let d = tempfile::tempdir().unwrap();
    fs::write(d.path().join("app.py"),"class Factory:\n    def save(self): pass\nclass Other:\n    def save(self): pass\ndef run():\n    Factory = Other\n    obj = Factory()\n    obj.save()\n").unwrap();
    let calls = targets(d.path(), "run");
    assert!(
        !calls.is_empty() && !calls.contains(&Some("Factory.save".into())),
        "{calls:?}"
    );
}

#[test]
fn lambda_body_is_distinct_from_argument_and_default() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    fs::write(p.join("a.py"),"def target(): pass\ndef main():\n    send(target)\n    send(lambda x=target(): target())\n").unwrap();
    let index = codegraph::Index::isolated(&p.canonicalize().unwrap()).unwrap();
    let g = index.graph().unwrap();
    let calls = &g
        .definitions()
        .find(|(_, f)| f.name == "main")
        .unwrap()
        .1
        .calls;
    let found: Vec<_> = calls
        .iter()
        .filter(|c| c.name == "target")
        .map(|c| (c.callback, c.lambda_body))
        .collect();
    assert_eq!(found, [(true, false), (false, false), (true, true)]);
}

#[test]
fn callback_candidates_work_in_both_directions() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    fs::write(
        p.join("a.py"),
        "def target(): pass\ndef main():\n    send(target)\n    send(lambda: target())\n",
    )
    .unwrap();
    for (mode, name, other) in [
        ("callers", "target", "main"),
        ("impact", "target", "main"),
        ("callees", "main", "target"),
    ] {
        let v = static_rows(p, &[mode, name, "--include-possible"]);
        let rows: Vec<_> = v["rows"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|r| r["symbol"] == other)
            .collect();
        assert_eq!(rows.len(), 2, "{v}");
        assert!(rows.iter().any(|r| r["detail"] == "passes target"));
        assert!(rows.iter().any(|r| r["detail"] == "lambda calls target"));
    }
}

fn static_rows(root: &Path, args: &[&str]) -> Value {
    let out = Command::new(env!("CARGO_BIN_EXE_codegraph"))
        .current_dir(root)
        .env("HOME", root)
        .env("TMPDIR", root)
        .args(args)
        .args(["--safe", "--json"])
        .output()
        .unwrap();
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(
        out.status.success()
            || (out.status.code() == Some(2)
                && v["errors"][0]
                    .as_str()
                    .unwrap()
                    .ends_with("static analysis incomplete, LSP disabled")),
        "{v}"
    );
    v
}

#[test]
fn immediate_lambda_paths_stay_indirect() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    fs::write(p.join("api.py"),"class Label(str):\n    def __new__(cls, render: Callable):\n        value = super().__new__(cls, render())\n        return value\ndef now(cb): return cb()\ndef later(cb): return lambda: cb()\ndef maybe(cb): return ok and cb()\n").unwrap();
    fs::write(p.join("app.py"),"from api import Label as Title, now, later, maybe\ndef target(): pass\ndef main():\n    Title(lambda: target())\n    now(lambda: target() if cond else None)\n    later(lambda: target())\n    maybe(lambda: target())\n    now(lambda: lambda: target())\ndef shadow(Title): Title(lambda: target())\n").unwrap();
    for (mode, name) in [
        ("callers", "target"),
        ("impact", "target"),
        ("callees", "main"),
    ] {
        let v = static_rows(p, &[mode, name]);
        let rows: Vec<_> = v["rows"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|r| r["kind"] == "via-lambda?graph")
            .collect();
        assert_eq!(rows.len(), 2, "{v}");
        assert!(
            rows.iter()
                .any(|r| r["detail"] == "via Title → lambda → target")
        );
        assert!(
            rows.iter()
                .any(|r| r["detail"] == "via now → lambda → target")
        );
    }
}
