use std::{fs, path::Path, process::Command};
fn index(p: &Path) -> String {
    use std::os::unix::fs::DirBuilderExt;
    if !p.join(".codegraph").exists() {
        fs::DirBuilder::new()
            .mode(0o700)
            .create(p.join(".codegraph"))
            .unwrap();
    }
    let out = Command::new(env!("CARGO_BIN_EXE_codegraph"))
        .env("HOME", p)
        .env("TMPDIR", std::env::temp_dir())
        .current_dir(p)
        .arg("index")
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    String::from_utf8(out.stdout).unwrap()
}
#[test]
fn bad_inputs_do_not_hide_valid_neighbors() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    fs::write(p.join("a.py"), b"\xff\0").unwrap();
    fs::write(p.join("b.py"), b"# coding: latin-1\ndef caf\xe9(): pass").unwrap();
    fs::write(p.join("c.py"), "def good(): pass").unwrap();
    fs::File::create(p.join("large.js"))
        .unwrap()
        .set_len(9 << 20)
        .unwrap();
    assert!(index(p).contains("symbols=2"));
    let i = codegraph::Index::current(&p.canonicalize().unwrap()).unwrap();
    let mut seen = false;
    i.visit(&p.canonicalize().unwrap(), "good", &mut |f| {
        seen |= f.ends_with("c.py");
        Ok(())
    })
    .unwrap();
    assert!(seen);
}

#[test]
fn source_boundary_rejects_symlinks_and_external_files() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().canonicalize().unwrap();
    let root = p.join("app");
    fs::create_dir(&root).unwrap();
    let ext = p.join("secret.txt");
    fs::write(&ext, "private").unwrap();
    std::os::unix::fs::symlink(&ext, root.join("fake.py")).unwrap();
    for path in [ext, root.join("fake.py")] {
        assert!(codegraph::source::read(&root, &path).is_err());
    }
}
#[test]
fn nested_sources_and_ignore_rules() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    fs::create_dir_all(p.join("pkg/build")).unwrap();
    fs::write(p.join("pkg/build/lib.py"), "def one(): pass").unwrap();
    fs::write(p.join("skip.py"), "def two(): pass").unwrap();
    fs::write(p.join(".gitignore"), "skip.py\n").unwrap();
    index(p);
    let i = codegraph::Index::current(&p.canonicalize().unwrap()).unwrap();
    assert!(i.sources().any(|f| f.ends_with("lib.py")));
    assert!(!i.sources().any(|f| f.ends_with("skip.py")));
}
#[test]
fn explicit_rules_reinclude_a_file_in_an_excluded_directory() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    fs::create_dir(p.join("build")).unwrap();
    for name in ["build/a.py", "build/b.py", "other.py"] {
        fs::write(p.join(name), "def x(): pass").unwrap();
    }
    index(p);
    fs::write(
        p.join(".codegraph/index.toml"),
        "include=['build/a.py']\nexclude=['other.py']",
    )
    .unwrap();
    assert!(index(p).contains("files=1"));
    let i = codegraph::Index::current(&p.canonicalize().unwrap()).unwrap();
    assert!(i.sources().any(|f| f.ends_with("a.py")));
}
#[test]
fn nested_tsconfig_inherits_aliases() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    fs::create_dir(p.join("pkg")).unwrap();
    fs::write(p.join("lib.ts"), "export function save(){}").unwrap();
    fs::write(
        p.join("pkg/app.ts"),
        "import {save} from '@/lib'; function useIt(){save()}",
    )
    .unwrap();
    fs::write(
        p.join("tsconfig.base.json"),
        r#"{"compilerOptions":{"paths":{"@/*":["./*"]}}}"#,
    )
    .unwrap();
    fs::write(
        p.join("pkg/tsconfig.json"),
        r#"{"extends":["../tsconfig.base"]}"#,
    )
    .unwrap();
    assert!(index(p).contains("pairs=1"));
    fs::write(
        p.join("tsconfig.base.json"),
        r#"{"extends":"./pkg/tsconfig.json"}"#,
    )
    .unwrap();
    assert!(index(p).contains("pairs=0"));
}
#[test]
fn query_errors_preserve_sessions_and_shutdown_is_orderly() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    fs::write(p.join("app.py"), "def leaf(): pass").unwrap();
    fs::write(
        p.join("config.toml"),
        "analysis.python.mode='dynamic'\npython-lsp.enabled=true\npython=['python3','peer.py']",
    )
    .unwrap();
    fs::write(
        p.join("peer.py"),
        r#"import sys,json
s=sys.stdin.buffer
while h:=s.readline():
 n=int(h.split(b':')[1]);s.readline();q=json.loads(s.read(n));m=q['method']
 with open('events','a') as f: print(m,file=f)
 if m=='exit':break
 if 'id' not in q:continue
 r={'capabilities':{}} if m=='initialize' else []
 b=json.dumps(dict(jsonrpc='2.0',id=q['id'],result=r)).encode()
 sys.stdout.buffer.write(f'Content-Length: {len(b)}\r\n\r\n'.encode()+b);sys.stdout.buffer.flush()
"#,
    )
    .unwrap();
    for target in ["leaf", "app.py:1:5"] {
        let out = Command::new(env!("CARGO_BIN_EXE_codegraph"))
            .current_dir(p)
            .env("HOME", p)
            .env("TMPDIR", p)
            .args([
                "refs",
                target,
                "--config",
                "config.toml",
                "--no-index",
                "--idle",
                "1",
            ])
            .output()
            .unwrap();
        assert_eq!(out.status.success(), target != "leaf", "{out:?}");
    }
    let end = std::time::Instant::now() + std::time::Duration::from_secs(3);
    loop {
        let events = fs::read_to_string(p.join("events")).unwrap();
        assert_eq!(
            events.lines().filter(|s| *s == "initialize").count(),
            1,
            "{events}"
        );
        if events.ends_with("shutdown\nexit\n") {
            break;
        }
        assert!(std::time::Instant::now() < end, "{events}");
        std::thread::yield_now();
    }
}
#[test]
fn small_edits_publish_bounded_changes_and_relink_unchanged_callers() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().canonicalize().unwrap();
    for n in 0..130 {
        fs::write(p.join(format!("f{n}.py")), format!("def f{n}(): pass")).unwrap();
    }
    fs::write(p.join("app.py"), "from f1 import f1\ndef app(): f1()").unwrap();
    assert!(index(&p).contains("pairs=1"));
    let base = p.join(".codegraph/cache/sources");
    let before = fs::read(&base).unwrap();
    fs::write(p.join("f1.py"), "def renamed(): pass").unwrap();
    assert!(index(&p).contains("pairs=0"));
    assert!(fs::read(&base).unwrap() == before);
    let i = codegraph::Index::current(&p).unwrap();
    assert!(
        i.graph()
            .unwrap()
            .definitions()
            .any(|(_, f)| f.name == "renamed")
    );
    fs::write(p.join("f2.py"), "def another(): pass").unwrap();
    index(&p);
    let j = codegraph::Index::current(&p).unwrap();
    for name in ["renamed", "another"] {
        assert!(
            j.graph()
                .unwrap()
                .definitions()
                .any(|(_, f)| f.name == name)
        );
    }
    fs::remove_file(p.join("f2.py")).unwrap();
    index(&p);
    let k = codegraph::Index::current(&p).unwrap();
    assert!(
        k.graph()
            .unwrap()
            .definitions()
            .any(|(_, f)| f.name == "renamed")
    );
    assert!(
        !k.graph()
            .unwrap()
            .definitions()
            .any(|(_, f)| f.name == "another")
    );
}

#[test]
fn corrupt_overlay_is_rejected_and_rebuilt() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().canonicalize().unwrap();
    for n in 0..128 {
        fs::write(p.join(format!("{n}.py")), "def one(): pass").unwrap();
    }
    index(&p);
    fs::write(p.join("0.py"), "def changed(): pass").unwrap();
    index(&p);
    let path = p.join(".codegraph/cache/changes");
    assert!(path.is_file());
    fs::write(&path, "damaged").unwrap();
    assert!(codegraph::Index::current(&p).is_err());
    index(&p);
    assert!(!path.exists());
    assert!(
        codegraph::Index::current(&p)
            .unwrap()
            .graph()
            .unwrap()
            .definitions()
            .any(|(_, f)| f.name == "changed")
    );
}

#[test]
fn python_encoding_ends_before_editor_settings() {
    let d = tempfile::tempdir().unwrap();
    let root = d.path().canonicalize().unwrap();
    let file = root.join("mod.py");
    fs::write(
        &file,
        b"# -*- coding: latin-1; mode: python -*-\ndef caf\xe9(): pass",
    )
    .unwrap();
    assert!(
        codegraph::source::read(&root, &file)
            .unwrap()
            .contains("café")
    );
}
