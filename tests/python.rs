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
    fs::write(
        p.join("config.toml"),
        "analysis.python.mode='dynamic'\npython-lsp.enabled=true\npython=['python3','peer.txt']",
    )
    .unwrap();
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

#[test]
fn python_effects_show_guards_cleanup_and_shared_helpers() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    fs::write(
        p.join("app.py"),
        r#"def save():
    with lock():
        commit()
def commit():
    if stale():
        raise ValueError("secret")
    try:
        output.write_bytes(b"secret")
    except OSError:
        for path in reversed(paths):
            path.unlink()
        raise
    finally:
        release()
def undo():
    with lock():
        commit()
def lock(): pass
def other():
    subscribe(lambda: commit())
"#,
    )
    .unwrap();
    let report = static_rows(p, &["impact", "save", "--effects", "--depth", "2"]);
    let rows = report["rows"].as_array().unwrap();
    let detail = |name: &str| {
        rows.iter()
            .find(|r| r["kind"] == "flow?effectgraph" && r["symbol"] == name)
            .and_then(|r| r["detail"].as_str())
            .unwrap_or("")
    };
    assert!(detail("save").contains("with@2-3"), "{report}");
    let steps = detail("commit");
    for token in [
        "if→raise@5-6",
        "except@9-12",
        "reversed@10",
        "finally@13-14",
    ] {
        assert!(steps.contains(token), "{steps}");
    }
    assert!(
        rows.iter().any(|r| r["kind"] == "shared?effectgraph"
            && r["symbol"] == "undo"
            && r["detail"] == "also calls commit"
            && r["site"] == "app.py:17:9"),
        "{report}"
    );
    assert!(!report.to_string().contains("secret"));
    assert!(!rows.iter().any(|r| r["symbol"] == "other"));
    let short = static_rows(p, &["impact", "save", "--effects", "--depth", "1"]);
    assert!(!short.to_string().contains("also calls commit"));
}

#[test]
fn python_effects_keep_early_returns_inside_their_owner() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    fs::write(p.join("a.py"),"def parse():\n    def inner():\n        if missing:\n            raise ValueError()\n    if invalid:\n        return None\n    return data\n").unwrap();
    let v = static_rows(p, &["impact", "parse", "--effects"]);
    assert!(v.to_string().contains("if→return None@5-6"), "{v}");
    assert!(!v.to_string().contains("raise@"));
}

#[test]
fn agent_flow_highlights_shared_validation_without_literal_values() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    fs::write(p.join("a.py"),"def run():\n    with lock():\n        stage()\ndef stage():\n    if bad:\n        raise ValueError()\n    return transform()\ndef preview(): return transform()\ndef transform():\n    if invalid():\n        raise ValueError()\n    return data\ndef invalid():\n    if len(parts) != 2 or token == 'redacted_data':\n        return None\n").unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_codegraph"))
        .current_dir(p)
        .env("HOME", p)
        .env("TMPDIR", p)
        .args([
            "impact",
            "run",
            "--effects",
            "--agent",
            "--depth",
            "4",
            "--safe",
        ])
        .output()
        .unwrap();
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(
        text.contains("also calls transform") && text.contains("preview"),
        "{text}"
    );
    assert!(
        text.contains("!= 2") && text.contains("token ==") && !text.contains("redacted_data"),
        "{text}"
    );
}

#[test]
fn long_python_flow_retains_final_guard_and_context_writes() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    let mut src = "def run():\n".to_owned();
    src.push_str(&"    if pending:\n        raise OSError()\n    log()\n".repeat(24));
    src.push_str("    if stale:\n        raise ValueError()\n    with protect():\n        flush()\ndef log(): pass\ndef protect(): pass\ndef flush(): pass\n");
    fs::write(p.join("app.py"), src).unwrap();
    let report = static_rows(p, &["impact", "run", "--effects"]);
    let detail = report["rows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["kind"] == "flow?effectgraph")
        .unwrap()["detail"]
        .as_str()
        .unwrap();
    assert!(
        detail.contains("if→raise@74-75") && detail.contains("protect@76 flush@77"),
        "{detail}"
    );
}

#[test]
fn python_flow_preserves_simple_mutation_receivers() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    fs::write(p.join("a.py"),"def update():\n    try:\n        created.append(path)\n        attempted.append(path)\n        os.replace(tmp, path)\n    except OSError:\n        path.unlink()\n").unwrap();
    let report = static_rows(p, &["impact", "update", "--effects"]);
    assert!(
        report
            .to_string()
            .contains("created.append@3 attempted.append@4 os.replace@5"),
        "{report}"
    );
}

#[test]
fn python_permission_steps_identify_the_receiver_without_assuming_its_type() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    fs::write(p.join("a.py"),"def protect():\n    if denied:\n        raise ValueError()\n    folder.mkdir()\n    folder.chmod(0o700)\n").unwrap();
    let v = static_rows(p, &["impact", "protect", "--effects"]);
    assert!(
        v.to_string().contains("folder.mkdir@4 folder.chmod@5"),
        "{v}"
    );
    assert!(!v.to_string().contains("write?effectgraph"));
}

#[test]
fn agent_report_distinguishes_shared_lock_from_nested_work_and_locates_permissions() {
    let d = tempfile::tempdir().unwrap();
    let root = d.path();
    fs::write(
        root.join("actions.py"),
        r#"def guard():
    try:
        yield
    finally:
        unlock()
def publish():
    with guard():
        store()
def store():
    if folder.is_symlink():
        raise ValueError()
    folder.mkdir(mode=0o700)
    folder.chmod(0o700)
def recover():
    with guard():
        revert()
"#,
    )
    .unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_codegraph"))
        .current_dir(root)
        .env("HOME", root)
        .env("TMPDIR", root)
        .args([
            "impact",
            "actions.publish",
            "--effects",
            "--agent",
            "--safe",
        ])
        .output()
        .unwrap();
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(
        text.lines()
            .any(|l| l.starts_with("shared? ") && l.contains("recover also calls guard")),
        "{text}"
    );
    assert!(
        text.lines()
            .any(|l| l.starts_with("peer-flow? ") && l.contains("recover with@15-16 guard@15")),
        "{text}"
    );
    assert!(
        text.contains("folder.mkdir@12") && text.contains("folder.chmod@13"),
        "{text}"
    );
}

fn compact_effects(source: &str, extra: &[&str]) -> String {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("actions.py"), source).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_codegraph"))
        .current_dir(dir.path())
        .env("HOME", dir.path())
        .env("TMPDIR", dir.path())
        .args([
            "impact",
            "actions.publish",
            "--effects",
            "--agent",
            "--safe",
        ])
        .args(extra)
        .output()
        .unwrap();
    assert!(
        out.status.success() || out.status.code() == Some(2),
        "{out:?}"
    );
    String::from_utf8(out.stdout).unwrap()
}

#[test]
fn shared_python_helper_identifies_both_call_sites() {
    let text = compact_effects(
        "def publish():\n    stage()\ndef stage():\n    transform()\ndef preview():\n    transform()\ndef transform():\n    if invalid:\n        raise ValueError()\n",
        &[],
    );
    assert!(
        text.lines().any(
            |line| line.contains(":6 preview also calls transform") && line.contains("stage:4")
        ),
        "{text}"
    );
}

#[test]
fn python_guards_distinguish_context_managers_from_arguments_and_body_calls() {
    let text = compact_effects(
        "def publish():\n    with lock(key()) as lease:\n        flush()\ndef restore():\n    with lock(name):\n        revert()\ndef lock(item):\n    yield item\n",
        &[],
    );
    let guards: Vec<_> = text.lines().filter(|l| l.starts_with("guard? ")).collect();
    assert_eq!(guards.len(), 2, "{text}");
    assert!(guards.iter().any(|l| l.contains(":2 publish with lock")));
    assert!(guards.iter().any(|l| l.contains(":5 restore with lock")));
}

#[test]
fn python_mode_evidence_accepts_only_literal_octal_permission_arguments() {
    let text = compact_effects(
        r#"def publish():
    if denied:
        raise ValueError()
    folder.mkdir(mode=0o700, parents=True)
    os.chmod(folder, 0o750)
    atomic_write(path, b"private", 0o600)
    other.chmod(mode="secret")
    os.chmod(path, 0o777 & mask)
    atomic_write(path, 0o111, dynamic)
    unknown(mode=0o345)
    folder.chmod(123456)
def atomic_write(path, data, mode): pass
"#,
        &[],
    );
    for value in [
        "folder.mkdir@4(0o700)",
        "os.chmod@5(0o750)",
        "atomic_write@6(0o600)",
    ] {
        assert!(text.contains(value), "{text}");
    }
    for hidden in ["private", "secret", "0o777", "0o111", "0o345", "123456"] {
        assert!(!text.contains(hidden), "{text}");
    }
}

#[test]
fn agent_budget_preserves_direct_callers_and_guards_before_secondary_edges() {
    let source = r#"def outer():
    run()
def run():
    publish()
def publish():
    with lock():
        file.unlink()
        file.unlink()
        file.unlink()
def lock():
    yield
"#;
    for flags in [["--max-results", "3"], ["--max-tokens", "66"]] {
        let text = compact_effects(source, &flags);
        assert!(
            text.contains("run ") && text.contains("publish with lock"),
            "{text}"
        );
        assert!(
            !text.contains("outer ") && text.contains("omitted"),
            "{text}"
        );
    }
}

#[test]
fn path_checks_keep_the_compared_root_even_between_other_guards() {
    let text = compact_effects(
        r#"def publish():
    if skip:
        return
    if (not folder.is_absolute() or folder.resolve().is_relative_to(root.resolve()) or folder.is_symlink()):
        raise ValueError("outside only")
    if invalid:
        raise ValueError()
"#,
        &[],
    );
    assert!(text.contains("not folder.is_absolute() or folder.resolve().is_relative_to(root.resolve()) or folder.is_symlink()"), "{text}");
}

#[test]
fn path_check_arguments_keep_identifiers_but_mask_literals_and_expressions() {
    for (arg, expected) in [
        ("workspace", "workspace"),
        ("'/private/example'", "…"),
        ("other.resolve(strict=hidden)", "…"),
        ("parent / 'private'", "…"),
        ("get_root(hidden)", "…"),
    ] {
        let text = compact_effects(
            &format!(
                "def publish():\n    if not dest.is_relative_to({arg}):\n        raise ValueError()\n"
            ),
            &[],
        );
        assert!(
            text.contains(&format!("not dest.is_relative_to({expected})")),
            "{text}"
        );
        assert!(
            !text.contains("private") && !text.contains("hidden"),
            "{text}"
        );
    }
}

#[test]
fn pytest_fixture_tracks_return_slots_without_guessing_by_name() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    fs::write(
        p.join("test_db.py"),
        r#"import pytest

@pytest.fixture(scope="module")
def database():
    def run(): pass
    return 1, run

@pytest.fixture
def factory():
    def run(): pass
    return run

def test_db(database):
    _, invoke = database
    invoke()
    invoke()

def test_factory(factory):
    factory()

def test_other(database):
    run, _ = database
    run()

def test_shadow(database):
    _, run = database
    run = lambda: None
    run()

def test_unknown(database):
    _, run = database
    run()

def helper(database):
    _, run = database
    run()
"#,
    )
    .unwrap();
    let stats = run(p, &["dev", "stats"]);
    assert_eq!(stats["codegraph"]["pairs"], 3, "{stats}");
    assert_eq!(stats["codegraph"]["call_sites"], 4);
    for (name, lines) in [
        ("database.run", vec![15, 16, 32]),
        ("factory.run", vec![19]),
    ] {
        // The deliberately unresolved run() calls can make safe mode partial.
        let result = Command::new(env!("CARGO_BIN_EXE_codegraph"))
            .current_dir(p)
            .env("HOME", p)
            .env("TMPDIR", p)
            .args(["callers", name, "--safe", "--tests", "--json"])
            .output()
            .unwrap();
        assert!(matches!(result.status.code(), Some(0 | 2)), "{result:?}");
        let report: Value = serde_json::from_slice(&result.stdout).unwrap();
        let actual: Vec<_> = report["rows"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["site"].as_str().unwrap())
            .collect();
        let expected: Vec<_> = lines
            .into_iter()
            .map(|l| format!("[test] test_db.py:{l}:5"))
            .collect();
        assert_eq!(actual, expected, "{report}");
    }
}

#[test]
fn pytest_yield_requires_a_unique_binding_and_an_injected_parameter() {
    let d = tempfile::tempdir().unwrap();
    fs::write(
        d.path().join("test_factory.py"),
        r#"import pytest
from pytest import fixture

@fixture
def factory():
    def execute(): pass
    yield (42, execute)

@pytest.fixture
def ambiguous():
    def invoke(): pass
    if enabled:
        return invoke
    return None

def test_yield(factory: tuple):
    (value, action) = factory
    action()

@pytest.mark.parametrize("factory", [(0, None)])
def test_override(factory):
    value, action = factory
    action()

def test_branch(ambiguous):
    ambiguous()

def test_rebound(factory):
    factory = (0, None)
    value, action = factory
    action()
"#,
    )
    .unwrap();
    let report = run(d.path(), &["dev", "stats"]);
    assert_eq!(report["codegraph"]["pairs"], 1, "{report}");
    let report = run(
        d.path(),
        &["callers", "factory.execute", "--safe", "--tests"],
    );
    assert_eq!(report["rows"][0]["symbol"], "test_yield", "{report}");
}

fn resolved_python(app: &str, name: &str) -> Vec<String> {
    let d = tempfile::tempdir().unwrap();
    fs::write(
        d.path().join("model.py"),
        r#"
class Root:
    def save(self): pass
class Left(Root): pass
class Right(Root):
    def save(self): pass
def make() -> Root: return Root()
def build(): return Right()
def pair() -> tuple[Left, Right]: return Left(), Right()
"#,
    )
    .unwrap();
    fs::write(d.path().join("app.py"), app).unwrap();
    targets(d.path(), name).into_iter().flatten().collect()
}

#[test]
fn imported_fields_and_nested_receivers_keep_their_origin() {
    let found = resolved_python(
        r#"
from model import Root as Record, Right
class Holder:
    def __init__(self, value: Record):
        self.value = value
        self.other = Right()
    def work(self):
        def inner():
            self.value.save()
            self.other.save()
"#,
        "Holder.work.inner",
    );
    assert_eq!(found, ["Root.save", "Right.save"]);
}

#[test]
fn c3_merges_imported_generic_bases_before_searching_super() {
    let found = resolved_python(
        r#"
from model import Left as L, Right
class Child(L[int], Right):
    def run(self):
        self.save()
        super().save()
"#,
        "Child.run",
    );
    assert_eq!(found, ["Right.save", "Right.save"]);
}

#[test]
fn opaque_and_cyclic_bases_stop_lookup() {
    let app = r#"
from model import Right
class A(B): pass
class B(A):
    def save(self): pass
class C(External, Right): pass
def run(a: A, c: C):
    a.save()
    c.save()
"#;
    assert!(resolved_python(app, "run").is_empty());
}

#[test]
fn imported_factories_and_tuple_returns_keep_their_module() {
    let found = resolved_python(
        r#"
import model
def run():
    model.make().save()
    model.build().save()
    a,b = model.pair()
    b.save()
"#,
        "run",
    );
    assert_eq!(
        found
            .iter()
            .filter(|label| label.ends_with(".save"))
            .collect::<Vec<_>>(),
        ["Root.save", "Right.save", "Right.save"]
    );
}

#[test]
fn typed_loops_and_comprehensions_distinguish_dictionary_values() {
    let found = resolved_python(
        r#"
from model import Root, Right
def run(xs: list[Root], pairs: dict[str,Right]):
    for item in xs:
        item.save()
    pairs["key"].save()
    return [value.save() for key,value in pairs.items()]
"#,
        "run",
    );
    assert_eq!(found, ["Root.save", "Right.save", "Right.save"]);
}

#[test]
fn conditional_import_is_local_to_its_branch() {
    let found = resolved_python(
        r#"
def run(flag):
    if flag:
        from model import make
        make()
    make()
"#,
        "run",
    );
    assert_eq!(found, ["make"]);
}

#[test]
fn assignments_and_parameters_can_hide_an_import() {
    let found = resolved_python(
        r#"
from model import Root
def run(Root):
    Root().save()
    item = Root()
    item.save()
"#,
        "run",
    );
    assert!(found.is_empty());
}

#[test]
fn relink_python_after_a_factory_signature_changes() {
    let d = tempfile::tempdir().unwrap();
    let root = d.path().canonicalize().unwrap();
    fs::write(
        root.join("app.py"),
        "from model import create\ndef run(): create().save()\n",
    )
    .unwrap();
    for name in ["First", "Second"] {
        fs::write(root.join("model.py"),format!("class First:\n    def save(self): pass\nclass Second:\n    def save(self): pass\ndef create() -> {name}: ...\n")).unwrap();
        codegraph::Index::refresh(&root).unwrap();
        let index = codegraph::Index::current(&root).unwrap();
        let graph = index.graph().unwrap();
        let f = graph
            .definitions()
            .find(|(_, f)| f.name == "run")
            .unwrap()
            .1;
        let id = f
            .calls
            .iter()
            .find(|c| c.name == "save")
            .unwrap()
            .to
            .unwrap();
        assert_eq!(graph.function(id).owner, name);
    }
}

#[test]
fn review_metaclass_is_not_a_base() {
    let d = tempfile::tempdir().unwrap();
    fs::write(
        d.path().join("app.py"),
        "class A(metaclass=type):\n    def run(self): self.save()\n    def save(self): pass\n",
    )
    .unwrap();
    assert_eq!(targets(d.path(), "A.run"), [Some("A.save".into())]);
}

#[test]
fn tuple_comprehension_keeps_outer_annotation() {
    let d = tempfile::tempdir().unwrap();
    fs::write(d.path().join("a.py"),"class A:\n    def save(self): pass\nclass B:\n    def save(self): pass\ndef run(x:A,pairs):\n    [x for x,y in pairs]\n    x.save()\n").unwrap();
    assert_eq!(targets(d.path(), "run"), [Some("A.save".into())]);
}

#[test]
fn nested_methods_are_not_lexical_bindings() {
    let d = tempfile::tempdir().unwrap();
    fs::write(d.path().join("sample.py"), "def local(): pass\ndef factory():\n    class Container:\n        def set(self): set()\n        def other(self): local()\n        def local(self): pass\n    return Container\ndef override():\n    def set(): pass\n    set()\n").unwrap();
    assert_eq!(targets(d.path(), "factory.set"), [None]);
    assert_eq!(targets(d.path(), "factory.other"), [Some("local".into())]);
    assert_eq!(targets(d.path(), "override"), [Some("override.set".into())]);
}

#[cfg(feature = "python-native")]
#[test]
fn native_reports_all_conditional_destinations_at_one_site() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("project");
    fs::create_dir(&root).unwrap();
    fs::write(
        root.join("demo.py"),
        "def a(): pass\ndef b(): pass\ndef f(flag):\n    pick = a if flag else b\n    pick()\n",
    )
    .unwrap();
    let worker = tmp.path().join("worker");
    let definitions = ["a", "b", "f"]
        .into_iter()
        .enumerate()
        .map(|(i, name)| {
            serde_json::json!({
                "name": name, "at":[0,i+1,5], "end":if i==2 {5} else {i+1}, "owner":"", "test":false
            })
        })
        .collect::<Vec<_>>();
    let response = serde_json::json!({
        "version":3, "language":"python", "workspaces":[{
            "files":["demo.py"],"definitions":definitions,"partial":false,
            "conditional":[[0,5,5]],"sites":[[[0,3,5],[0,5,5],[0,1,5]],[[0,3,5],[0,5,5],[0,2,5]]]
        }]
    });
    fs::write(
        &worker,
        format!("#!/bin/sh\ncat >/dev/null\necho '{response}'\n"),
    )
    .unwrap();
    fs::set_permissions(&worker, fs::Permissions::from_mode(0o700)).unwrap();
    let config = tmp.path().join("settings.toml");
    fs::write(&config, "[python]\nmode='native'\n").unwrap();
    let command = |args: &[&str]| {
        let out = Command::new(env!("CARGO_BIN_EXE_codegraph"))
            .current_dir(&root)
            .env("HOME", tmp.path())
            .env("TMPDIR", tmp.path())
            .env("CODEGRAPH_NATIVE_PYTHON", &worker)
            .args(args)
            .arg("--config")
            .arg(&config)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        out.stdout
    };
    command(&["index"]);
    let status: Value = serde_json::from_slice(&command(&["index", "--status", "--json"])).unwrap();
    assert_eq!(status["languages"]["python"]["call_sites"], 1);
    assert_eq!(status["languages"]["python"]["resolved_calls"], 1);
    let v: Value = serde_json::from_slice(&command(&["callees", "demo.py:3:5", "--json"])).unwrap();
    let rows = v["rows"].as_array().unwrap();
    assert_eq!(
        rows.iter()
            .map(|r| r["symbol"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["a", "b"]
    );
    assert!(
        rows.iter()
            .all(|r| r["kind"].as_str().unwrap().contains("conditional"))
    );
}
