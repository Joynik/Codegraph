use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

fn run(root: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_codegraph"))
        .current_dir(root)
        .env("HOME", root)
        // Index checks also call the library in this process. Both sides must use
        // the same temporary cache, keyed by the unique fixture root.
        .env(
            "TMPDIR",
            if args.contains(&"--no-index") || args.contains(&"--safe") {
                root.to_owned()
            } else {
                std::env::temp_dir()
            },
        )
        .args(args)
        .output()
        .unwrap()
}
fn ok(out: Output) -> String {
    assert!(out.status.success(), "{:?}", out);
    String::from_utf8(out.stdout).unwrap()
}

#[test]
fn safe_static_queries_ignore_disk_state_and_never_fall_back() {
    let d = tempfile::tempdir().unwrap();
    let root = d.path();
    fs::write(root.join("lib.rs"), "fn leaf(){} fn parent(){leaf()}").unwrap();
    fs::write(root.join(".codegraph"), "invalid").unwrap();
    let outside = tempfile::NamedTempFile::new().unwrap();
    std::os::unix::fs::symlink(outside.path(), root.join("outside.rs")).unwrap();
    assert!(ok(run(root, &["--safe", "impact", "leaf"])).contains("parent"));
    for mode in ["start", "init", "index", "refs", "def"] {
        assert!(!run(root, &[mode, "leaf", "--safe"]).status.success());
    }
    assert!(
        !run(root, &["impact", "outside.rs:1:1", "--safe"])
            .status
            .success()
    );
    assert_eq!(
        fs::read_to_string(root.join(".codegraph")).unwrap(),
        "invalid"
    );
}

#[test]
fn edits_sync_open_buffers_and_config_changes_restart() {
    let d = tempfile::tempdir().unwrap();
    let root = d.path();
    fs::write(
        root.join("config.toml"),
        format!(
            "analysis.python.mode='dynamic'\npython-lsp.enabled=true\npython=['python3','{}/tests/sync_peer.py']",
            env!("CARGO_MANIFEST_DIR")
        ),
    )
    .unwrap();
    let query = || {
        ok(run(
            root,
            &[
                "def",
                "a.py:1:1",
                "--config",
                "config.toml",
                "--no-index",
                "--idle",
                "3",
            ],
        ))
    };
    for n in 1..=3 {
        fs::write(root.join("a.py"), format!("{}x=1\n#😀", " ".repeat(n))).unwrap();
        assert!(query().contains(&format!("a.py:1:{}", n + 1)));
    }
    fs::write(root.join("pyproject.toml"), "[project]").unwrap();
    query();
    let events = fs::read_to_string(root.join("events")).unwrap();
    assert_eq!(events.matches("didChange").count(), 2);
    assert_eq!(events.lines().filter(|s| *s == "initialize").count(), 2);
}

fn python_project(root: &Path) {
    fs::write(
        root.join("config.toml"),
        format!(
            "analysis.python.mode='dynamic'\npython-lsp.enabled=true\npython=['python3','{}/tests/scope_peer.py']",
            env!("CARGO_MANIFEST_DIR")
        ),
    )
    .unwrap();
    fs::write(root.join("a.py"), "def leaf(): pass\ndef parent(): leaf()").unwrap();
    ok(run(root, &["index"]));
}

#[test]
fn saved_python_tree_survives_frontend_edits_but_not_new_callers() {
    let d = tempfile::tempdir().unwrap();
    let root = d.path();
    python_project(root);
    let cached = || {
        let output = run(
            root,
            &[
                "callers",
                "a.py:1:6",
                "--config",
                "config.toml",
                "--timings",
            ],
        );
        let hit = String::from_utf8_lossy(&output.stderr).contains("cached_trees=1");
        assert!(ok(output).contains("parent"));
        hit
    };
    assert!(!cached());
    assert!(cached());
    fs::write(root.join("client.ts"), "function other(){}").unwrap();
    ok(run(root, &["index"]));
    assert!(cached());
    fs::write(root.join("new.py"), "from a import leaf\ndef new(): leaf()").unwrap();
    ok(run(root, &["index"]));
    assert!(!cached());
}

#[test]
fn enrichment_publishes_a_tree_for_a_later_session() {
    let d = tempfile::tempdir().unwrap();
    let root = d.path();
    python_project(root);
    fs::write(
        root.join("config.toml"),
        format!(
            "analysis.python.mode='dynamic'\npython-lsp.enabled=true\npython=['python3','{}/tests/sync_peer.py']",
            env!("CARGO_MANIFEST_DIR")
        ),
    )
    .unwrap();
    ok(run(root, &["index"]));
    let cfg = ["--config", "config.toml"];
    ok(run(
        root,
        &[
            "start", "--enrich", "a.py:1:6", "--idle", "4", cfg[0], cfg[1],
        ],
    ));
    let until = std::time::Instant::now() + std::time::Duration::from_secs(3);
    let cache = codegraph::Index::cache_dir(&root.canonicalize().unwrap()).unwrap();
    while !fs::read_dir(&cache)
        .unwrap()
        .flatten()
        .any(|e| e.file_name().to_string_lossy().starts_with("tree-"))
    {
        assert!(std::time::Instant::now() < until, "tree was not published");
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let result = run(
        root,
        &[
            "impact",
            "a.py:1:6",
            "--idle",
            "0",
            "--timings",
            cfg[0],
            cfg[1],
        ],
    );
    assert!(
        String::from_utf8_lossy(&result.stderr).contains("cached_trees=1"),
        "{result:?}"
    );
    assert!(ok(result).contains("parent"));
}

#[test]
fn agent_snippets_show_guard_and_call_without_neighbor_statements() {
    let d = tempfile::tempdir().unwrap();
    let root = d.path();
    fs::write(root.join("lib.rs"),"fn leaf(x:i32) { let private_value = x; }\nfn parent(ok:bool){\n let unrelated=5;\n if ok {\n leaf(\n  7\n );\n }\n}").unwrap();
    let answer = ok(run(root, &["impact", "leaf", "--safe", "--agent"]));
    for text in ["fn leaf", "if ok", "leaf(", "7", "parent"] {
        assert!(answer.contains(text), "{answer}");
    }
    assert!(
        !answer.contains("private_value") && !answer.contains("unrelated"),
        "{answer}"
    );
}

#[test]
fn effects_follow_calls_once_and_ignore_comments_and_unrelated_functions() {
    let d = tempfile::tempdir().unwrap();
    let root = d.path();
    fs::write(
        root.join("app.py"),
        r#"import os
def write():
    os.remove("hidden-path")
def outer():
    # requests.get("fake")
    write()
    write()
def unused():
    subprocess.run(["private"])
def caller():
    outer()
"#,
    )
    .unwrap();
    let out = ok(run(
        root,
        &["impact", "outer", "--effects", "--safe", "--agent"],
    ));
    assert_eq!(out.matches("delete?").count(), 1, "{out}");
    assert!(out.contains("app.py") && out.contains("write"), "{out}");
    assert!(
        !out.contains("network?") && !out.contains("process?") && !out.contains("hidden-path"),
        "{out}"
    );
}

#[test]
fn immutable_graph_survives_atomic_replacement_and_recovers_from_damage() {
    let d = tempfile::tempdir().unwrap();
    let root = d.path().canonicalize().unwrap();
    let file = root.join("lib.rs");
    fs::write(&file, "fn before(){}").unwrap();
    ok(run(&root, &["index"]));
    let before = codegraph::Index::current(&root).unwrap();
    fs::write(file, "fn after(){}").unwrap();
    ok(run(&root, &["index"]));
    assert_eq!(
        before.graph().unwrap().definitions().next().unwrap().1.name,
        "before"
    );
    let path = codegraph::Index::cache_dir(&root).unwrap().join("sources");
    let mut data = fs::read(&path).unwrap();
    *data.last_mut().unwrap() ^= 1;
    fs::write(&path, data).unwrap();
    assert!(codegraph::Index::current(&root).is_err());
    ok(run(&root, &["index"]));
    assert_eq!(
        codegraph::Index::current(&root)
            .unwrap()
            .graph()
            .unwrap()
            .definitions()
            .next()
            .unwrap()
            .1
            .name,
        "after"
    );
}

#[test]
fn index_does_not_trust_a_symlink_to_another_cache_file() {
    let d = tempfile::tempdir().unwrap();
    let root = d.path().canonicalize().unwrap();
    fs::write(root.join("lib.rs"), "fn example(){}").unwrap();
    ok(run(&root, &["index"]));
    let path = codegraph::Index::cache_dir(&root).unwrap().join("sources");
    let copy = d.path().join("copy");
    fs::rename(&path, &copy).unwrap();
    std::os::unix::fs::symlink(copy, &path).unwrap();
    assert!(codegraph::Index::current(&root).is_err());
    ok(run(&root, &["index"]));
    assert!(!path.is_symlink());
}

#[test]
fn index_checksum_covers_multiple_writer_buffers() {
    let d = tempfile::tempdir().unwrap();
    let root = d.path().canonicalize().unwrap();
    for i in 0..40 {
        fs::write(
            root.join(format!("file{i}.py")),
            format!("def function{i}(): pass"),
        )
        .unwrap();
    }
    ok(run(&root, &["index"]));
    let index = codegraph::Index::current(&root).unwrap();
    assert_eq!(index.graph().unwrap().definitions().count(), 40);
}

#[test]
fn effects_show_repeated_checks_and_persistence_in_source_order() {
    let d = tempfile::tempdir().unwrap();
    fs::write(d.path().join("lib.rs"), "fn verify() {}\nfn change() {\n verify();\n stage();\n verify();\n file.write_all(bytes);\n}\nfn caller() { change(); }").unwrap();
    let out = ok(run(
        d.path(),
        &["impact", "change", "--effects", "--safe", "--compact"],
    ));
    assert!(
        out.contains("source-order?") && out.contains("verify@3 stage@4 verify@5 write_all@6"),
        "{out}"
    );
    assert!(out.contains("write?"), "{out}");
}

#[test]
fn qualified_methods_in_two_languages_still_require_disambiguation() {
    let d = tempfile::tempdir().unwrap();
    fs::write(
        d.path().join("lib.rs"),
        "struct A; impl A { fn save(&self) {} fn caller(&self) { self.save(); } }",
    )
    .unwrap();
    fs::write(d.path().join("other.ts"), "class A { save() {} }").unwrap();
    let out = run(d.path(), &["impact", "A.save", "--safe"]);
    let error = String::from_utf8(out.stderr).unwrap();
    assert!(
        !out.status.success() && error.contains("multiple candidate workspaces"),
        "{error}"
    );
    let rust = ok(run(
        d.path(),
        &["impact", "A.save", "--safe", "--lang", "rust"],
    ));
    assert!(
        rust.contains("lib.rs") && !rust.contains("other.ts"),
        "{rust}"
    );
}

#[test]
fn long_source_order_marks_gap_and_keeps_final_calls() {
    let d = tempfile::tempdir().unwrap();
    let calls = "    verify();\n".repeat(34);
    fs::write(
        d.path().join("lib.rs"),
        format!("fn save() {{\n{calls}    finish();\n}}\nfn caller() {{ save(); }}"),
    )
    .unwrap();
    let out = ok(run(
        d.path(),
        &["impact", "save", "--safe", "--effects", "--compact"],
    ));
    assert!(
        out.contains("verify@25 …(+3) verify@29") && out.contains("finish@36"),
        "{out}"
    );
}

#[test]
fn effects_take_priority_over_call_order_when_space_is_limited() {
    let d = tempfile::tempdir().unwrap();
    fs::write(
        d.path().join("lib.rs"),
        "fn change(){ verify(); stage(); file.write_all(bytes); }",
    )
    .unwrap();
    let out = run(
        d.path(),
        &[
            "impact",
            "change",
            "--effects",
            "--safe",
            "--compact",
            "--max-results",
            "2",
        ],
    );
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(
        text.contains("write?") && !text.contains("source-order?"),
        "{text}"
    );
}

#[test]
fn source_order_handles_nested_receiver_calls() {
    let d = tempfile::tempdir().unwrap();
    fs::write(
        d.path().join("lib.rs"),
        "fn change(){factory().save(); done();}\nfn caller(){change();}",
    )
    .unwrap();
    let text = ok(run(
        d.path(),
        &["impact", "change", "--effects", "--safe", "--compact"],
    ));
    assert!(text.contains("factory@1 save@1 done@1"), "{text}");
}

#[test]
fn rust_operation_order_distinguishes_guards_propagation_and_absent_arguments() {
    let d = tempfile::tempdir().unwrap();
    fs::write(
        d.path().join("lib.rs"),
        r#"fn apply() {
 if items.is_empty() { return Err("private"); }
 let handler = registry::get(key)?;
 let item = items.remove(key).ok_or("private")?;
 handler.update(key, None)?;
 if handler.read()? != expected { return Err("private"); }
 store.write_all(bytes);
}
fn caller(){ apply(); }"#,
    )
    .unwrap();
    let out = ok(run(
        d.path(),
        &["impact", "apply", "--safe", "--effects", "--compact"],
    ));
    for step in [
        "items.is_empty@2",
        "return Err@2",
        "registry::get?@3",
        "items.remove@4",
        "ok_or?@4",
        "handler.update(_,None)?@5",
        "handler.read?@6",
        "return Err@6",
    ] {
        assert!(out.contains(step), "{step}: {out}");
    }
    assert!(!out.contains("private"));
}

#[test]
fn rust_file_module_selects_free_function_and_its_effects() {
    for path in ["storage.rs", "storage/mod.rs"] {
        let d = tempfile::tempdir().unwrap();
        let file = d.path().join(path);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(
            &file,
            "fn persist(){check(); stage(); disk.write_all(data);}\nfn save(){persist();}",
        )
        .unwrap();
        fs::write(d.path().join("other.rs"), "fn persist(){}").unwrap();
        let out = ok(run(
            d.path(),
            &[
                "impact",
                "storage.persist",
                "--agent",
                "--effects",
                "--safe",
            ],
        ));
        assert!(
            out.contains(path) && out.contains("save") && out.contains("writes@1"),
            "{out}"
        );
        assert!(!out.contains("other.rs"), "{out}");
    }
}

#[test]
fn identical_rust_module_names_require_an_explicit_choice() {
    let d = tempfile::tempdir().unwrap();
    for dir in ["first", "second"] {
        let folder = d.path().join(dir);
        fs::create_dir(&folder).unwrap();
        fs::write(folder.join("storage.rs"), "fn save(){}").unwrap();
    }
    let out = run(d.path(), &["impact", "storage.save", "--agent", "--safe"]);
    let hints = String::from_utf8(out.stdout).unwrap();
    assert!(
        !out.status.success()
            && hints.contains("first/storage.rs")
            && hints.contains("second/storage.rs"),
        "{hints}"
    );
}
