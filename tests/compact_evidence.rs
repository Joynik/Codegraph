use std::{fs, process::Command};

fn impact(src: &str, args: &[&str]) -> String {
    let d = tempfile::tempdir().unwrap();
    fs::write(d.path().join("lib.rs"), src).unwrap();
    let result = Command::new(env!("CARGO_BIN_EXE_codegraph"))
        .current_dir(d.path())
        .env("HOME", d.path())
        .env("TMPDIR", d.path())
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

#[test]
fn compact_owner_is_inherited_only_for_unique_methods() {
    let out = impact(
        "struct Store; impl Store { fn save(&self){} fn apply(&self){self.save();} fn run(&self){self.apply();} }",
        &["Store.save"],
    );
    assert!(
        out.contains("Store.save") && out.contains("apply ") && !out.contains("Store.apply"),
        "{out}"
    );
    let out = impact(
        "struct Store; impl Store { fn save(&self){} fn apply(&self){self.save();} } fn apply(s:Store){Store::save(&s);}",
        &["Store.save"],
    );
    assert!(out.contains("Store.apply"), "{out}");
}

#[test]
fn stages_keep_checks_and_failures_distinct_from_mutation_and_write() {
    let out = impact(
        "fn save(){\n if entries.is_empty(){return Err(e);}\n entries.remove(key);\n verify_source()?;\n disk.write_all(data)?;\n}\nfn run(){save();}",
        &["save", "--effects"],
    );
    for label in [
        "checks@2,4",
        "mutations@3",
        "writes@5",
        "errors@2",
        "source-order?",
    ] {
        assert!(out.contains(label), "{out}");
    }
}

#[test]
fn agent_links_fallible_setup_and_local_storage_types_once() {
    let src = r#"type Records = Map<String, Record>;
struct Record { enabled: bool }
struct Store;
impl Store {
 fn reload(&mut self){self.rows = disk::load("secret")?;}
 fn count(&self){}
 fn list(&mut self){
   self.reload()?;
   let records: Records = load("hidden")?;
   self.count();
   self.count();
 }
}"#;
    let out = impact(src, &["Store.count", "--agent"]);
    for fact in [
        "reload@5",
        "disk::load",
        "Records@1",
        "Map<String, Record>",
        "Record@2",
    ] {
        assert!(out.contains(fact), "{fact}: {out}");
    }
    assert_eq!(out.matches("Records@1").count(), 1);
    assert!(!out.contains("secret") && !out.contains("hidden"), "{out}");
}

#[test]
fn agent_shows_adjacent_lookup_key_without_argument_values() {
    let out = impact(
        "type Records = Map<String, Row>;\nfn key(){}\nfn list(){\n let entries: Records = read()?;\n let id = key();\n let row = entries.get(id.as_ref());\n}",
        &["key", "--agent"],
    );
    assert!(out.contains("entries.get(id…)@6"), "{out}");
}

#[test]
fn compact_batches_reuse_spare_bytes_but_respect_explicit_limits() {
    let mut src = "fn left(){}\nfn right(){}\n".to_string();
    for i in 0..34 {
        src.push_str(&format!("fn f{i}(){{left();right();}}\n"));
    }
    let opts = ["left", "right", "--max-tokens", "2000"];
    let out = impact(&src, &opts);
    assert!(
        !out.contains("omitted") && out.matches("f33 ").count() == 2,
        "{out}"
    );
    let out = impact(&src, &[&opts[..], &["--max-results", "4"]].concat());
    assert!(
        out.contains("omitted")
            && out.matches("def ").count() == 2
            && out.matches("1←").count() == 2
            && !out.contains("f1 "),
        "{out}"
    );
    let out = impact(&src, &["left", "right", "--max-tokens", "75"]);
    assert!(
        out.len() <= 225 && out.contains("omitted") && out.matches("1←").count() == 2,
        "{out}"
    );
}

#[test]
fn ambiguous_batch_name_uses_a_unique_connected_owner_in_either_order() {
    let src = "struct Store; impl Store {fn save(&self){} fn change(&self){ self.save(); }}\nfn change(){}";
    for args in [["Store.save", "change"], ["change", "Store.save"]] {
        let out = impact(src, &args);
        assert!(out.contains("change → Store.change"), "{out}");
        assert_eq!(out.matches("def ").count(), 2, "{out}");
    }
}

#[test]
fn ambiguous_batch_does_not_guess_between_unrelated_or_competing_methods() {
    let src = "struct A; impl A {fn save(&self){} fn change(&self){ self.save(); }}\nstruct B; impl B {fn save(&self){} fn change(&self){ self.save(); }}\nfn other(){}";
    for args in [vec!["A.save", "B.save", "change"], vec!["other", "change"]] {
        let out = impact(src, &args);
        assert!(!out.contains("change →"), "{out}");
    }
}

#[test]
fn agent_shows_dispatch_fields_and_avoids_repeating_summary_sites() {
    let src = r#"fn save(){check(); entries.remove(key); disk.write_all(data);}
fn run(action: Action) {
    match action {
        Action::Save { key, targets } => { save(); }
        Action::Skip => unrelated(),
    }
}"#;
    let out = impact(src, &["save", "--agent", "--effects"]);
    assert!(out.contains("Action::Save { key, targets }@4"), "{out}");
    assert!(!out.contains("unrelated"), "{out}");
    assert_eq!(
        out.lines().filter(|line| line.ends_with("1:4")).count(),
        1,
        "{out}"
    );
    assert!(
        out.contains("checks@1") && out.contains("writes@1"),
        "{out}"
    );
}

#[test]
fn agent_omits_literal_patterns_and_guards_from_dispatch_hints() {
    let src = r#"fn save(){}
fn run(action: Action) {
    match action {
        Action::Save { key: "private" } if confidential() => save(),
        _ => (),
    }
}"#;
    let out = impact(src, &["save", "--agent"]);
    assert!(
        out.contains("save()") && !out.contains("private") && !out.contains("confidential"),
        "{out}"
    );
}

#[test]
fn agent_spends_the_excerpt_limit_on_arguments_instead_of_indentation() {
    let pad = " ".repeat(120);
    let src = format!(
        "fn save(){{}}\nfn run(){{ save(\n{pad}first,\n{pad}\"two  words\",\n{pad}last\n); }}"
    );
    let out = impact(&src, &["save", "--agent"]);
    assert!(out.contains("first, \"two  words\", last"), "{out}");
}

#[test]
fn agent_batch_shares_upstream_calls_but_keeps_both_roots_and_depths() {
    let src = "fn a(){}\nfn b(){}\nfn step(){b();}\nfn join(){a(); step();}\nfn entry(){join();}";
    let out = impact(src, &["a", "b", "--agent"]);
    assert_eq!(out.matches("entry 5:").count(), 1, "{out}");
    assert!(out.contains("2←g") && out.contains("3←g #1"), "{out}");
    assert!(
        out.contains("def lib.rs:1:4") && out.contains("def lib.rs:2:4"),
        "{out}"
    );
    let single = impact(src, &["b", "--agent"]);
    assert!(!single.contains("#1"), "{single}");
    let plain = impact(src, &["a", "b"]);
    assert_eq!(plain.matches("entry 5:").count(), 2, "{plain}");
}

#[test]
fn agent_groups_equal_excerpts_per_file_with_all_line_numbers() {
    let out = impact(
        "fn a(){}\nfn b(){}\nfn run(){\n a();\n a();\n b();\n}",
        &["a", "b", "--agent"],
    );
    assert!(out.contains("4,5 a()"), "{out}");
}

#[test]
fn python_agent_folds_only_adjacent_plain_ranges_and_reuses_shared_flows() {
    let d = tempfile::tempdir().unwrap();
    fs::write(
        d.path().join("app.py"),
        r#"def save():
    for item in data:
        if first:
            continue
        if second:
            continue
        if third:
            continue
        if last:
            continue
        item.unlink()
def one():
    save()
def two():
    save()
"#,
    )
    .unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_codegraph"))
        .current_dir(d.path())
        .env("HOME", d.path())
        .env("TMPDIR", d.path())
        .args(["impact", "one", "two", "--agent", "--effects", "--safe"])
        .output()
        .unwrap();
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(
        text.contains("if→continue@3-4 [first] if→continue@5-6,7-8 if→continue@9-10 [last]"),
        "{text}"
    );
    assert_eq!(text.matches("if→continue@3-4").count(), 1, "{text}");
    let anchor = text
        .lines()
        .find(|l| l.starts_with("flow? #") && l.contains(" save "))
        .unwrap();
    let reference = anchor.split_whitespace().nth(1).unwrap();
    assert!(
        text.lines().any(|l| l == format!("flow? {reference}")),
        "{text}"
    );
}

#[test]
fn python_agent_shares_identical_evidence_without_losing_call_sites() {
    let d = tempfile::tempdir().unwrap();
    fs::write(
        d.path().join("app.py"),
        "def save(): pass\ndef go():\n    save()\n    save()\n    if allowed:\n        save()\n",
    )
    .unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_codegraph"))
        .current_dir(d.path())
        .env("HOME", d.path())
        .env("TMPDIR", d.path())
        .args(["impact", "save", "--agent", "--effects", "--safe"])
        .output()
        .unwrap();
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(
        text.contains("3,4 save()") && text.contains("6 if allowed ⇒ save()"),
        "{text}"
    );
}

#[test]
fn agent_groups_python_effects_by_depth_file_and_owner() {
    let d = tempfile::tempdir().unwrap();
    fs::write(d.path().join("app.py"),"import os\ndef save():\n    os.unlink(tmp)\n    os.replace(tmp, dst)\n    os.unlink(dst)\n    flush()\ndef flush():\n    os.fsync(fd)\n").unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_codegraph"))
        .current_dir(d.path())
        .env("HOME", d.path())
        .env("TMPDIR", d.path())
        .args(["impact", "save", "--effects", "--safe", "--agent"])
        .output()
        .unwrap();
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(
        text.contains("depth=0 app.py save delete?3:8,5:8 write?4:8"),
        "{text}"
    );
    assert!(text.contains("depth=1 app.py flush write?8:8"), "{text}");
}
