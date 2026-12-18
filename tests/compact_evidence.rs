use std::{fs, process::Command};

fn impact(src: &str, args: &[&str]) -> String {
    let d = tempfile::tempdir().unwrap();
    fs::write(d.path().join("lib.rs"), src).unwrap();
    let result = Command::new(env!("CARGO_BIN_EXE_codegraph"))
        .current_dir(d.path())
        .args(["impact", "--safe", "--compact"])
        .args(args)
        .output()
        .unwrap();
    assert!(matches!(result.status.code(), Some(0 | 2)), "{result:?}");
    String::from_utf8(result.stdout).unwrap()
}

#[test]
fn unique_aliases_share_one_traversal_in_either_order() {
    let src = "struct Store; impl Store {fn save(&self){ check(); stage(); persist(); } fn run(&self){self.save();}}";
    for names in [
        ["Other.save", "save", "Store.save"],
        ["save", "Store.save", "Other.save"],
    ] {
        let mut args = names.to_vec();
        args.push("--effects");
        let out = impact(src, &args);
        assert!(out.contains("Other.save → Store.save"), "{out}");
        assert_eq!(out.matches("source-order?").count(), 1, "{out}");
        assert_eq!(out.matches("def ").count(), 1, "{out}");
    }
}
