use std::{fs, path::Path, process::Command};
fn run(root: &Path, args: &[&str]) -> String {
    let output = Command::new(env!("CARGO_BIN_EXE_codegraph"))
        .current_dir(root)
        .env("HOME", root)
        .env("TMPDIR", root)
        .args(["--config", "server.toml"])
        .args(args)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    String::from_utf8(output.stdout).unwrap()
}
fn fixture() -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    fs::write(p.join("server.toml"), "rust=['python3','peer.py']").unwrap();
    fs::write(
        p.join("lib.rs"),
        "struct A;\nimpl A {fn emit(&self){}}\nfn send(a:A){a.emit()}\n",
    )
    .unwrap();
    fs::write(
        p.join("peer.py"),
        r#"import sys,json
s=sys.stdin.buffer
while h:=s.readline():
 n=int(h.split(b':')[1]);s.readline();q=json.loads(s.read(n));m=q['method']
 with open('events','a') as f: print(m, 'params' in q,file=f)
 if m=='initialized':
  b=json.dumps(dict(jsonrpc="2.0",method="experimental/serverStatus",params=dict(quiescent=True))).encode()
  sys.stdout.buffer.write(f'Content-Length: {len(b)}\r\n\r\n'.encode()+b);sys.stdout.buffer.flush()
 if m=='exit':break
 if 'id' not in q:continue
 p=q.get('params') or {}
 def loc(l,c):
  a=dict(line=l,character=c)
  return dict(uri=p['textDocument']['uri'],range=dict(start=a,end=a))
 r=[]
 if m=='initialize':r={'capabilities':{'definitionProvider':True,'referencesProvider':True}}
 if m=='textDocument/definition':r=[loc(1,11)]
 if m=='textDocument/references' and p['position']['line']==1:r=[loc(2,15)]
 b=json.dumps(dict(jsonrpc='2.0',id=q['id'],result=r)).encode()
 sys.stdout.buffer.write(f'Content-Length: {len(b)}\r\n\r\n'.encode()+b);sys.stdout.buffer.flush()
"#,
    )
    .unwrap();
    d
}
#[test]
fn index_probes_calls_and_omits_shutdown_params() {
    let d = fixture();
    run(d.path(), &["index"]);
    let events = fs::read_to_string(d.path().join("events")).unwrap_or_default();
    assert!(events.contains("textDocument/definition"));
    assert!(events.contains("shutdown False\nexit False"));
}

#[test]
fn references_are_collected_once_per_function() {
    let d = fixture();
    run(d.path(), &["index"]);
    run(d.path(), &["index"]);
    let events = fs::read_to_string(d.path().join("events")).unwrap();
    assert_eq!(events.matches("textDocument/references").count(), 2);
    assert_eq!(events.matches("initialize ").count(), 1);
}

#[test]
fn offline_queries_resolve_names_and_sites_without_starting_a_server() {
    let d = fixture();
    let p = d.path();
    run(p, &["index"]);
    let before = fs::read(p.join("events")).unwrap();
    for (mode, name, expected) in [
        ("def", "lib.rs:3:16", "lib.rs:2:12"),
        ("refs", "emit", "lib.rs:3:16"),
        ("callers", "emit", "send"),
        ("callees", "send", "emit"),
        ("impact", "emit", "send"),
    ] {
        let answer = run(p, &[mode, name, "--context", "1"]);
        assert!(answer.contains(expected), "{answer}");
    }
    assert_eq!(before, fs::read(p.join("events")).unwrap());
}

#[test]
fn scoped_callbacks_and_macro_receivers_keep_distinct_roles() {
    let d = fixture();
    let p = d.path();
    fs::write(p.join("lib.rs"),"struct A;\nimpl A {fn emit(&self){}}\nfn send(a:A){assert!(a.emit()); register(A::emit)}\n").unwrap();
    run(p, &["index"]);
    let direct = run(p, &["callers", "emit"]);
    assert!(
        direct.contains("send") && !direct.contains("callback"),
        "{direct}"
    );
    let all = run(p, &["impact", "emit", "--include-possible"]);
    assert!(
        all.contains("callback?graph") && all.contains("lib.rs:3:45"),
        "{all}"
    );
}

#[test]
fn trait_methods_do_not_claim_concrete_calls() {
    let d = fixture();
    let p = d.path();
    fs::write(p.join("lib.rs"),"trait Sink {fn emit(&self);}\nstruct A; impl Sink for A {fn emit(&self){}}\nstruct B; impl B {fn emit(&self){}}").unwrap();
    run(p, &["index"]);
    let out = run(p, &["impact", "Sink.emit", "--include-possible"]);
    assert!(
        out.contains("impl?graph")
            && out.contains("A.emit")
            && !out.contains("B.emit")
            && !out.contains("←"),
        "{out}"
    );
}
