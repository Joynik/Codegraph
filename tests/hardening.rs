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
