use std::{
    fs,
    path::Path,
    process::{Command, Output},
};
fn run(root: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_codegraph"))
        .current_dir(root)
        .env("HOME", root)
        .env("TMPDIR", root)
        .args(args)
        .output()
        .unwrap()
}
fn ok(out: Output) -> String {
    assert!(out.status.success(), "{out:?}");
    String::from_utf8(out.stdout).unwrap()
}
#[test]
fn stalled_reference_request_keeps_completed_callers() {
    let d = tempfile::tempdir().unwrap();
    let root = d.path();
    fs::write(root.join("lib.rs"), "fn leaf(){}\nfn parent(){leaf()}").unwrap();
    // This peer serves the hierarchy and never answers references.
    fs::write(
        root.join("config.toml"),
        format!(
            "analysis.rust.mode='dynamic'\nrust-lsp.enabled=true\nrust=['python3','{}/tests/scope_peer.py']",
            env!("CARGO_MANIFEST_DIR")
        ),
    )
    .unwrap();
    ok(run(root, &["index"]));
    let start = std::time::Instant::now();
    let out = run(
        root,
        &[
            "impact",
            "lib.rs:1:5",
            "--config",
            "config.toml",
            "--timeout",
            "8",
            "--rpc-timeout",
            "1",
            "--json",
        ],
    );
    assert!(start.elapsed().as_secs() < 5);
    let body = String::from_utf8_lossy(&out.stdout);
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    assert!(
        body.contains("parent")
            && body.contains("textDocument/references")
            && body.contains("timeout"),
        "{out:?}"
    );
}

fn parse(out: Output) -> serde_json::Value {
    serde_json::from_slice(&out.stdout).unwrap_or_else(|_| panic!("{out:?}"))
}

#[test]
fn unknown_owner_can_only_redirect_to_a_unique_method() {
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    fs::write(r.join("lib.rs"),"struct Workspace; impl Workspace { fn remove_discovered(&self){} fn change(&self){self.remove_discovered()} }").unwrap();
    let query = || run(r, &["impact", "Sync.remove_discovered", "--safe", "--json"]);
    let result = parse(query());
    assert_eq!(
        result["corrections"]["Sync.remove_discovered"], "Workspace.remove_discovered",
        "{result}"
    );
    assert!(
        result["rows"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v["symbol"] == "Workspace.change")
    );
    fs::write(r.join("other.rs"), "struct Sync;").unwrap();
    assert!(!query().status.success());
    fs::write(
        r.join("other.rs"),
        "struct Other; impl Other {fn remove_discovered(&self){}}",
    )
    .unwrap();
    let ambiguous = query();
    assert!(!ambiguous.status.success());
    assert!(parse(ambiguous).get("corrections").is_none());
}

#[test]
fn enum_variant_tracks_only_its_match_arms() {
    let d = tempfile::tempdir().unwrap();
    let root = d.path();
    fs::write(
        root.join("lib.rs"),
        r#"
enum Action { Remove {key:String}, Other, New(u8) }
struct Workspace;
impl Workspace {
 fn change(&self,a:Action){
  match a {
   Action::Remove{key}=> self.delete(key),
   Action::Other => self.ignore(),
   Action::New(n) => self.insert(n)
  }
 }
 fn delete(&self,k:String){std::fs::remove_file(k).unwrap();}
 fn ignore(&self){}
 fn insert(&self,n:u8){}
}
"#,
    )
    .unwrap();
    fs::write(root.join("ui.ts"), "const Remove = 'Remove';").unwrap();
    for (variant, method) in [("Remove", "delete"), ("Other", "ignore"), ("New", "insert")] {
        let name = format!("Action.{variant}");
        let out = ok(run(
            root,
            &["impact", &name, "--effects", "--safe", "--json"],
        ));
        let json: serde_json::Value = serde_json::from_str(&out).unwrap();
        let rows = json["rows"].as_array().unwrap();
        for expected in [&name, "Workspace.change", &format!("Workspace.{method}")] {
            assert!(rows.iter().any(|row| row["symbol"] == *expected), "{out}");
        }
        assert_eq!(out.contains("delete?"), variant == "Remove", "{out}");
        assert_eq!(out.contains("Workspace.ignore"), variant == "Other");
    }
}

#[test]
fn failed_server_retains_resolved_sites_without_guessing_unresolved_calls() {
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    fs::write(r.join("lib.rs"),"struct S; impl S {fn leaf(&self){} fn parent(&self){self.leaf()}} fn unknown<T>(x:T){x.leaf()}").unwrap();
    fs::write(
        r.join("config.toml"),
        "analysis.rust.mode='dynamic'\nrust-lsp.enabled=true\nrust=['./no-server']",
    )
    .unwrap();
    ok(run(r, &["index"]));
    for flags in [vec!["--safe"], vec!["--config", "config.toml"]] {
        let mut args = vec!["impact", "S.leaf", "--json"];
        args.extend(flags);
        let out = run(r, &args);
        assert_eq!(out.status.code(), Some(2), "{out:?}");
        let report = parse(out);
        let rows = report["rows"].as_array().unwrap();
        assert!(rows.iter().any(|v| v["symbol"] == "S.parent"), "{report}");
        assert!(!rows.iter().any(|v| v["symbol"] == "unknown"));
        assert!(report["errors"][0].as_str().unwrap().contains("incomplete"));
    }
}

#[test]
fn suggest_locations_for_typos_and_collisions_without_substitution() {
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    fs::write(r.join("first.rs"), "struct A; impl A {fn publish(&self){}}").unwrap();
    fs::write(
        r.join("second.rs"),
        "struct B; impl B {fn publish(&self){}}",
    )
    .unwrap();
    fs::write(r.join("client.ts"), "function publish(){}").unwrap();
    for name in ["publish", "publsh", "A.publsh"] {
        let out = run(r, &["impact", name, "--lang", "rust", "--safe", "--json"]);
        assert_eq!(out.status.code(), Some(2));
        let data = parse(out);
        assert_eq!(data["rows"], serde_json::json!([]));
        let options = data["suggestions"][name]
            .as_array()
            .unwrap_or_else(|| panic!("{data}"));
        assert_eq!(options.len(), 2);
        assert_eq!(options[0], "A.publish first.rs:1:22");
        assert_eq!(options[1], "B.publish second.rs:1:22");
    }
}

#[test]
fn timeout_log_identifies_the_method_without_disclosing_query_or_path() {
    let d = tempfile::tempdir().unwrap();
    let root = d.path();
    let cfg = root.join(".config/codegraph");
    fs::create_dir_all(&cfg).unwrap();
    fs::write(
        cfg.join("config.toml"),
        format!(
            "analysis.rust.mode='dynamic'\nrust-lsp.enabled=true\nrust=['python3','{}/tests/scope_peer.py']\n[logging]\nenabled=true",
            env!("CARGO_MANIFEST_DIR")
        ),
    )
    .unwrap();
    fs::write(root.join("confidential.rs"), "fn private_symbol(){}").unwrap();
    let out = run(
        root,
        &[
            "impact",
            "confidential.rs:1:4",
            "--timeout",
            "6",
            "--rpc-timeout",
            "1",
            "--no-index",
        ],
    );
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    let log = fs::read_to_string(root.join(".codegraph/logs/errors.jsonl")).unwrap();
    assert!(
        !log.contains("private_symbol")
            && !log.contains("confidential")
            && !log.contains(root.to_str().unwrap())
    );
    let e = log
        .lines()
        .map(|s| serde_json::from_str::<serde_json::Value>(s).unwrap())
        .find(|v| v["method"] == "textDocument/references")
        .unwrap_or_else(|| panic!("{log}"));
    assert_eq!(e["language"], "rust");
    assert_eq!(e["kind"], "timeout");
    assert_eq!(e["limit_ms"], 1000);
    assert!(e["elapsed_ms"].as_u64().unwrap() >= 1000);
    assert!(e["remaining_ms"].as_u64().unwrap() > 0);
}

#[test]
fn suggest_compound_names_without_matching_single_words_or_reordering() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    fs::write(p.join("lib.rs"), "struct Store; impl Store { fn remove_item(&self){} fn remove(&self){} fn item_remove(&self){} }").unwrap();
    for name in [
        "removeItem",
        "remove_cached_item",
        "remove_item_entry",
        "cachedRemoveItem",
    ] {
        let out = run(p, &["impact", name, "--safe", "--json"]);
        assert_eq!(out.status.code(), Some(2));
        let data = parse(out);
        let hints = data["suggestions"][name]
            .as_array()
            .unwrap_or_else(|| panic!("{data}"));
        assert_eq!(hints.len(), 1);
        assert!(hints[0].as_str().unwrap().starts_with("Store.remove_item "));
        assert_eq!(data["rows"], serde_json::json!([]));
    }
}

#[test]
fn agent_reports_retry_on_cold_and_indexed_misses_without_executing_it() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    fs::write(
        p.join("lib.rs"),
        "struct Store; impl Store { fn remove_item(&self){} }",
    )
    .unwrap();
    for effects in [false, true] {
        let mut args = vec!["impact", "remove_item_entry", "--agent"];
        if effects {
            args.push("--effects");
        }
        let out = run(p, &args);
        assert_eq!(out.status.code(), Some(2));
        let text = String::from_utf8(out.stdout).unwrap();
        assert!(text.starts_with("try impact Store.remove_item "), "{text}");
        assert_eq!(text.contains("--effects"), effects);
        assert!(text.contains("lib.rs:1:"), "{text}");
        assert_eq!(text.lines().count(), 1);
    }
}

#[test]
fn prefer_same_spelling_when_compound_candidates_tie() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    fs::write(
        p.join("lib.rs"),
        "enum Action { RemoveItem }\nstruct Store; impl Store { fn remove_item(&self){} }",
    )
    .unwrap();
    for (name, first) in [
        ("remove_item_entry", "Store.remove_item "),
        ("RemoveItemEntry", "Action.RemoveItem "),
    ] {
        let data = parse(run(p, &["impact", name, "--safe", "--json"]));
        let hints = data["suggestions"][name].as_array().unwrap();
        assert_eq!(hints.len(), 2);
        assert!(hints[0].as_str().unwrap().starts_with(first), "{data}");
    }
}
