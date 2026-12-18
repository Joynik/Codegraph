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
    assert_eq!(targets(p, "Child.build"), [saved.clone()]);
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
