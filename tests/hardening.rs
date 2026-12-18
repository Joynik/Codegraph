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
