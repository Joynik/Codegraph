use std::{fs, process::Command};

fn cli(root: &std::path::Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_codegraph"));
    cmd.current_dir(root).env("TMPDIR", root).env("HOME", root);
    cmd
}

#[test]
fn help_and_version_work_without_project_files() {
    let dir = tempfile::tempdir().unwrap();
    for (args, needle) in [
        (vec![], "init"),
        (vec!["-h"], "--max-tokens"),
        (vec!["-V"], env!("CARGO_PKG_VERSION")),
    ] {
        let out = cli(dir.path()).args(args).output().unwrap();
        assert!(
            out.status.success() && String::from_utf8_lossy(&out.stdout).contains(needle),
            "{out:?}"
        );
    }
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
}

#[test]
fn init_creates_private_persistent_state_and_preserves_overrides() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("app.py"), "def hello(): pass").unwrap();
    let init = || {
        let out = cli(root)
            .args(["init", "--index-only", "--json"])
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        assert!(
            serde_json::from_slice::<serde_json::Value>(&out.stdout).unwrap()["ready"]
                .as_bool()
                .unwrap()
        );
    };
    init();
    assert!(root.join(".codegraph/cache/sources").is_file());
    for path in [".config/codegraph/config.toml", ".codegraph/config.toml"] {
        assert!(root.join(path).is_file());
        fs::write(root.join(path), "prefer_project_tsc = false").unwrap();
    }
    init();
    for path in [".config/codegraph/config.toml", ".codegraph/config.toml"] {
        let text = fs::read_to_string(root.join(path)).unwrap();
        assert!(
            text.lines()
                .any(|line| line == "prefer_project_tsc = false")
        );
        let table: toml::Table = text.parse().unwrap();
        assert_eq!(
            table["javascript-lsp"]["prefer_project_tsc"].as_bool(),
            Some(false)
        );
        assert_eq!(table["config_version"].as_integer(), Some(13));
        assert!(!table["global"].as_table().unwrap().contains_key("agent"));
    }
}

#[test]
fn init_refuses_redirected_state() {
    let dir = tempfile::tempdir().unwrap();
    let other = tempfile::tempdir().unwrap();
    std::os::unix::fs::symlink(other.path(), dir.path().join(".codegraph")).unwrap();
    let out = cli(dir.path())
        .args(["init", "--index-only"])
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert_eq!(fs::read_dir(other.path()).unwrap().count(), 0);
}

#[test]
fn init_starts_detected_server_with_local_override() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("app.py"), "def hello(): pass").unwrap();
    assert!(
        cli(root)
            .args(["init", "--index-only"])
            .output()
            .unwrap()
            .status
            .success()
    );
    fs::write(
        root.join(".config/codegraph/config.toml"),
        "analysis.python.mode='dynamic'\npython-lsp.enabled=true\npython=['./missing']",
    )
    .unwrap();
    fs::write(
        root.join(".codegraph/config.toml"),
        format!(
            "analysis.python.mode='dynamic'\npython-lsp.enabled=true\npython=['python3','{}/tests/server.py','normal']",
            env!("CARGO_MANIFEST_DIR")
        ),
    )
    .unwrap();
    let out = cli(root)
        .args(["init", "--idle", "1", "--json"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let data: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(data["lang"], "python");
    assert_eq!(data["ready"], true);
}

fn index(root: &std::path::Path) -> codegraph::Index {
    let out = cli(root).args(["init", "--index-only"]).output().unwrap();
    assert!(out.status.success(), "{out:?}");
    codegraph::Index::current(&root.canonicalize().unwrap()).unwrap()
}
fn pairs(root: &std::path::Path) -> Vec<(String, String)> {
    let snapshot = index(root);
    let graph = snapshot.graph().unwrap();
    let mut result = Vec::new();
    for (_, f) in graph.definitions() {
        for c in &f.calls {
            if let Some(to) = c.to {
                result.push((f.name.clone(), graph.function(to).name.clone()));
            }
        }
    }
    result
}
#[test]
fn tsconfig_aliases_relink_unchanged_callers_and_reject_ambiguous_fallbacks() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir(root.join("ui")).unwrap();
    fs::write(
        root.join("ui/button.tsx"),
        "export function Button(){return <div/>}",
    )
    .unwrap();
    fs::write(
        root.join("app.tsx"),
        "import {Button} from '@/button'; function View(){return <Button/>}",
    )
    .unwrap();
    let config = root.join("tsconfig.json");
    fs::write(
        &config,
        r#"{// paths
    "compilerOptions":{"paths":{"@/*":["./ui/*"],},},}"#,
    )
    .unwrap();
    assert_eq!(pairs(root), vec![("View".into(), "Button".into())]);
    fs::write(
        &config,
        r#"{"compilerOptions":{"paths":{"@/*":["./missing/*","./ui/*"]}}}"#,
    )
    .unwrap();
    assert!(pairs(root).is_empty());
    fs::remove_file(config).unwrap();
    assert!(pairs(root).is_empty());
}
#[test]
fn rust_module_aliases_and_parent_imports_resolve_across_files() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir(root.join("src")).unwrap();
    fs::write(
        root.join("src/lib.rs"),
        "mod storage; mod client; fn shared() {}",
    )
    .unwrap();
    fs::write(root.join("src/storage.rs"), "pub fn store() {}").unwrap();
    fs::write(
        root.join("src/client.rs"),
        "use crate::storage as db; use super::shared; fn run(){db::store(); shared();}",
    )
    .unwrap();
    assert_eq!(
        pairs(root),
        vec![
            ("run".into(), "store".into()),
            ("run".into(), "shared".into())
        ]
    );
}
#[test]
fn relations_report_types_imports_and_configuration_without_values() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(
        root.join("app.ts"),
        "import {Base} from './types';\nexport class View implements Base {}",
    )
    .unwrap();
    fs::write(root.join("types.ts"), "export interface Base {}").unwrap();
    fs::write(root.join("Cargo.toml"), "[package]\nname='private-value'").unwrap();
    fs::create_dir_all(root.join(".github/workflows")).unwrap();
    fs::write(
        root.join(".github/workflows/check.yml"),
        "name: private-value",
    )
    .unwrap();
    let out = cli(root).args(["relations", "--json"]).output().unwrap();
    assert!(out.status.success(), "{out:?}");
    let response = String::from_utf8(out.stdout).unwrap();
    assert!(!response.contains("private-value"));
    for needle in [
        "implements",
        "View",
        "Base",
        "import",
        "export",
        "interface",
        "Cargo.toml",
        ".github/workflows/check.yml",
        "app.ts:2:",
    ] {
        assert!(response.contains(needle), "{response}");
    }
}

#[test]
fn configuration_filter_is_exact_and_mapping_has_a_source_location() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("app.config.ts"), "export function config(){}").unwrap();
    fs::write(
        root.join("tsconfig.json"),
        "{\n\"compilerOptions\":{\"paths\":{\n\"alias\":[\"./src/index\"]}}}",
    )
    .unwrap();
    let query = |kind: &str| {
        let out = cli(root)
            .args(["relations", kind, "--json"])
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        serde_json::from_slice::<serde_json::Value>(&out.stdout).unwrap()
    };
    assert_eq!(query("config")["rows"].as_array().unwrap().len(), 1);
    assert_eq!(query("paths")["rows"][0]["site"], "tsconfig.json:3:1");
}

#[test]
fn type_signatures_do_not_become_function_bodies() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("app.ts"), "type Options = { run: () => void }").unwrap();
    fs::write(root.join("lib.rs"), "trait Store { fn save(&self); }").unwrap();
    let snapshot = index(root);
    let graph = snapshot.graph().unwrap();
    assert_eq!(graph.definitions().count(), 0);
    assert_eq!(
        graph
            .files
            .iter()
            .flat_map(|m| &m.relations)
            .filter(|r| r.kind == "signature")
            .count(),
        2
    );
}

#[test]
fn reference_covers_every_public_command_and_option() {
    let dir = tempfile::tempdir().unwrap();
    let out = cli(dir.path()).arg("-h").output().unwrap();
    assert!(out.status.success());
    let help = String::from_utf8(out.stdout).unwrap();
    let reference = include_str!("../docs/commands.md");
    let mut commands = 0;
    let mut options = 0;
    for line in help.lines().map(str::trim) {
        if let Some((name, _)) = line.strip_prefix("- ").and_then(|s| s.split_once(':')) {
            assert!(
                reference.lines().any(|h| h == format!("### {name}")),
                "missing {name}"
            );
            commands += 1;
        } else if line.starts_with('-') {
            for option in line.split_whitespace().take_while(|w| w.starts_with('-')) {
                let flag = option.trim_end_matches(',');
                assert!(
                    reference
                        .split("## All options")
                        .nth(1)
                        .unwrap()
                        .contains(&format!("`{flag}")),
                    "missing {flag}"
                );
                options += 1;
            }
        }
    }
    assert!(commands > 0 && options > 0);
}

#[test]
fn version_aliases_match_and_are_discoverable() {
    let dir = tempfile::tempdir().unwrap();
    for flag in ["-V", "-v", "--version"] {
        let out = cli(dir.path()).arg(flag).output().unwrap();
        assert!(out.status.success(), "{out:?}");
        assert_eq!(
            String::from_utf8(out.stdout).unwrap(),
            format!("codegraph {}\n", env!("CARGO_PKG_VERSION"))
        );
        assert!(out.stderr.is_empty());
        for args in [vec![], vec!["-h"], vec!["--help"]] {
            let help = cli(dir.path()).args(args).output().unwrap();
            assert!(
                String::from_utf8_lossy(&help.stdout).contains(flag),
                "{flag}"
            );
        }
    }
}

#[test]
fn rust_resolves_declared_modules_and_explicit_parent_globs_only() {
    let d = tempfile::tempdir().unwrap();
    let root = d.path();
    fs::create_dir_all(root.join("src/api")).unwrap();
    for (path, text) in [
        ("lib.rs", "mod io; mod api;"),
        ("io.rs", "pub fn save(){}"),
        (
            "api.rs",
            "mod child; use crate::io; fn helper(){} fn execute(){child::run()}",
        ),
        (
            "api/child.rs",
            "use super::*; pub fn run(){helper(); io::save();}",
        ),
    ] {
        fs::write(root.join("src").join(path), text).unwrap();
    }
    let mut actual = pairs(root);
    actual.sort();
    assert_eq!(
        actual,
        [
            ("execute".into(), "run".into()),
            ("run".into(), "helper".into()),
            ("run".into(), "save".into())
        ]
    );
    for imports in [
        "",
        "use super::*; use other::*;",
        "use super::*; use other::{io,helper};",
    ] {
        fs::write(
            root.join("src/api/child.rs"),
            format!("{imports} pub fn run(){{helper(); io::save();}}"),
        )
        .unwrap();
        assert_eq!(pairs(root), [("execute".into(), "run".into())], "{imports}");
    }
}

#[test]
fn binding_scope_excludes_initializers_and_parameter_types() {
    let d = tempfile::tempdir().unwrap();
    let root = d.path();
    fs::write(
        root.join("lib.rs"),
        "fn item(){} fn build(){let item=item(); item();} fn ignore(item:fn()){item();}",
    )
    .unwrap();
    fs::write(root.join("app.tsx"),"function Button(){} function View({id}:Props<typeof Button>){return <Button/>} function Wrapper({Button}:Props){return <Button/>}").unwrap();
    let mut actual = pairs(root);
    actual.sort();
    assert_eq!(
        actual,
        [
            ("View".into(), "Button".into()),
            ("build".into(), "item".into())
        ]
    );
}

#[test]
fn default_trait_methods_link_without_guessing_concrete_dispatch() {
    let d = tempfile::tempdir().unwrap();
    fs::write(d.path().join("lib.rs"),"trait Run {fn tick(&self){} fn start(&self){self.tick()} } struct Worker; impl Run for Worker {fn tick(&self){}}").unwrap();
    let snapshot = index(d.path());
    let g = snapshot.graph().unwrap();
    let (_, f) = g.definitions().find(|(_, f)| f.name == "start").unwrap();
    assert_eq!(g.function(f.calls[0].to.unwrap()).label(), "Run.tick");
}

#[test]
fn rust_macro_expressions_exclude_opaque_macros_and_methods() {
    let d = tempfile::tempdir().unwrap();
    fs::write(d.path().join("lib.rs"),"fn ready()->bool{true} fn run(){assert!(ready()); assert_eq!(ready(),true); custom!(ready()); assert!(obj.ready()); assert!(other::ready());}").unwrap();
    assert_eq!(
        pairs(d.path()),
        [
            ("run".into(), "ready".into()),
            ("run".into(), "ready".into())
        ]
    );
}

#[test]
fn rust_loop_and_tuple_bindings_are_not_imported_callbacks() {
    let d = tempfile::tempdir().unwrap();
    let root = d.path();
    fs::create_dir(root.join("src")).unwrap();
    fs::write(root.join("src/lib.rs"), "mod child; fn file(){}").unwrap();
    fs::write(root.join("src/child.rs"),"use super::*; fn build(){for (file, id) in entries {path.join(file);} let (file, n) = entry; path.join(file);}").unwrap();
    assert!(pairs(root).is_empty());
}

#[test]
fn rust_super_counts_inline_modules_before_external_parents() {
    let d = tempfile::tempdir().unwrap();
    let root = d.path();
    fs::create_dir_all(root.join("src/outer")).unwrap();
    fs::write(root.join("src/lib.rs"), "mod outer; fn target(){}").unwrap();
    fs::write(root.join("src/outer.rs"), "mod child; fn target(){}").unwrap();
    fs::write(
        root.join("src/outer/child.rs"),
        "mod inner { fn inspect(){super::super::target();} }",
    )
    .unwrap();
    let snapshot = index(root);
    let g = snapshot.graph().unwrap();
    let (_, f) = g.definitions().find(|(_, f)| f.name == "inspect").unwrap();
    assert_eq!(
        g.files[f.calls[0].to.unwrap().0].path,
        std::path::Path::new("src/outer.rs")
    );
}

#[test]
fn index_separates_repeated_calls_from_callback_candidates() {
    let d = tempfile::tempdir().unwrap();
    fs::write(
        d.path().join("app.ts"),
        "function target(){} function run(){target(); target(); register(target)}",
    )
    .unwrap();
    let out = cli(d.path()).arg("index").output().unwrap();
    assert!(out.status.success(), "{out:?}");
    let summary = String::from_utf8(out.stdout).unwrap();
    for expected in ["calls=2", "pairs=1", "callbacks=1"] {
        assert!(
            summary.split_whitespace().any(|word| word == expected),
            "{summary}"
        );
    }
}

#[test]
fn dotted_typescript_module_does_not_bind_to_its_prefix() {
    let d = tempfile::tempdir().unwrap();
    let root = d.path();
    for path in ["storage.utils.ts", "storage.ts"] {
        fs::write(root.join(path), "export function save(){}").unwrap();
    }
    fs::write(
        root.join("app.ts"),
        "import {save} from './storage.utils'; function run(){save()}",
    )
    .unwrap();
    let i = index(root);
    let g = i.graph().unwrap();
    let f = g.definitions().find(|(_, f)| f.name == "run").unwrap().1;
    assert_eq!(
        g.files[f.calls[0].to.unwrap().0].path,
        std::path::Path::new("storage.utils.ts")
    );
}

#[test]
fn python_imports_distinguish_package_and_absolute_names() {
    let d = tempfile::tempdir().unwrap();
    let root = d.path();
    fs::create_dir(root.join("pkg")).unwrap();
    fs::write(root.join("pkg/__init__.py"), "def init(): pass").unwrap();
    fs::write(
        root.join("pkg/utils.py"),
        "def save(): pass\ndef local(): pass",
    )
    .unwrap();
    fs::write(root.join("utils.py"), "def save(): pass\ndef load(): pass").unwrap();
    fs::write(root.join("pkg/app.py"),"from utils import save, load as read\nfrom .utils import local\nfrom pkg import init\ndef run():\n save()\n read()\n local()\n init()").unwrap();
    let i = index(root);
    let g = i.graph().unwrap();
    let f = g.definitions().find(|(_, f)| f.name == "run").unwrap().1;
    let paths: Vec<_> = f
        .calls
        .iter()
        .map(|c| c.to.map(|id| g.files[id.0].path.to_str().unwrap()))
        .collect();
    assert_eq!(
        paths,
        [
            Some("utils.py"),
            Some("utils.py"),
            Some("pkg/utils.py"),
            Some("pkg/__init__.py")
        ]
    );
}

#[test]
fn imported_rust_type_does_not_bind_to_unrelated_impl() {
    let d = tempfile::tempdir().unwrap();
    fs::create_dir(d.path().join("src")).unwrap();
    fs::write(
        d.path().join("src/lib.rs"),
        "mod other; use external::Store; fn run(){Store::save()}",
    )
    .unwrap();
    fs::write(
        d.path().join("src/other.rs"),
        "struct Store; impl Store {fn save(){}}",
    )
    .unwrap();
    assert!(pairs(d.path()).is_empty());
}

#[test]
fn relations_budget_includes_later_targets() {
    let d = tempfile::tempdir().unwrap();
    fs::write(d.path().join("a.ts"), "class A{} class B{} interface C{}").unwrap();
    let out = cli(d.path())
        .args([
            "relations",
            "class",
            "interface",
            "--json",
            "--max-results",
            "2",
        ])
        .output()
        .unwrap();
    let result: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(result["rows"][1]["target"], "interface");
    assert_eq!(result["omitted"], 1);
}

#[test]
fn graph_recognizes_singular_test_directories() {
    let d = tempfile::tempdir().unwrap();
    fs::create_dir(d.path().join("test")).unwrap();
    fs::write(d.path().join("test/case.ts"), "function check(){}").unwrap();
    let snapshot = index(d.path());
    assert!(
        snapshot
            .graph()
            .unwrap()
            .definitions()
            .next()
            .unwrap()
            .1
            .test
    );
}

#[test]
fn split_impl_uses_the_declaring_type_through_parent_globs() {
    let d = tempfile::tempdir().unwrap();
    fs::create_dir(d.path().join("src")).unwrap();
    fs::write(
        d.path().join("src/lib.rs"),
        "mod child; mod other; struct Store; impl Store {fn open(&self){self.save()}}",
    )
    .unwrap();
    fs::write(
        d.path().join("src/child.rs"),
        "use super::*; impl Store {fn save(&self){}}",
    )
    .unwrap();
    fs::write(
        d.path().join("src/other.rs"),
        "struct Store; impl Store {fn save(&self){}}",
    )
    .unwrap();
    let i = index(d.path());
    let g = i.graph().unwrap();
    let f = g.definitions().find(|(_, f)| f.name == "open").unwrap().1;
    assert_eq!(
        g.files[f.calls[0].to.unwrap().0].path,
        std::path::Path::new("src/child.rs")
    );
}

#[test]
fn crate_root_can_import_a_type_from_a_declared_module() {
    let d = tempfile::tempdir().unwrap();
    fs::create_dir(d.path().join("src")).unwrap();
    fs::write(
        d.path().join("src/main.rs"),
        "mod data; use data::Store; fn main(){Store::open()}",
    )
    .unwrap();
    fs::write(
        d.path().join("src/data.rs"),
        "pub struct Store; impl Store {pub fn open(){}}",
    )
    .unwrap();
    assert_eq!(pairs(d.path()), [("main".into(), "open".into())]);
}

#[test]
fn python_local_imports_respect_aliases_and_function_scope() {
    let d = tempfile::tempdir().unwrap();
    for module in ["a.py", "b.py"] {
        fs::write(d.path().join(module), "def run(): pass\ndef other(): pass").unwrap();
    }
    fs::write(d.path().join("app.py"),"from a import run\ndef direct():\n from b import run\n run()\ndef alias():\n from b import other as run\n run()\ndef outer(): run()\ndef uncertain(flag):\n if flag:\n  from b import run\n run()\n").unwrap();
    let snapshot = index(d.path());
    let g = snapshot.graph().unwrap();
    let dest = |name: &str| {
        g.definitions()
            .find(|(_, f)| f.name == name)
            .unwrap()
            .1
            .calls[0]
            .to
            .map(|id| {
                (
                    g.files[id.0].path.to_str().unwrap(),
                    g.function(id).name.as_str(),
                )
            })
    };
    assert_eq!(dest("direct"), Some(("b.py", "run")));
    assert_eq!(dest("alias"), Some(("b.py", "other")));
    assert_eq!(dest("outer"), Some(("a.py", "run")));
    assert_eq!(dest("uncertain"), None);
}

#[test]
fn destructured_js_bindings_shadow_imports_but_property_keys_do_not() {
    for ext in ["ts", "js"] {
        let d = tempfile::tempdir().unwrap();
        fs::write(d.path().join("api.js"), "export function run(){}").unwrap();
        fs::write(
            d.path().join(format!("app.{ext}")),
            r#"
 import {run} from './api';
 function direct(o){const {run}=o;run()}
 function nested(o){const {inner:{handler:run}}=o;run()}
 function array(o){const [run=()=>{}]=o;run()}
 function keep(o){const {run:alias}=o;run()}
 function param({run:other}){run()}
 "#,
        )
        .unwrap();
        assert_eq!(
            pairs(d.path()),
            [
                ("keep".into(), "run".into()),
                ("param".into(), "run".into())
            ]
        );
    }
}

#[test]
fn nested_python_definition_replaces_earlier_local_import() {
    let d = tempfile::tempdir().unwrap();
    fs::write(d.path().join("b.py"), "def run(): pass").unwrap();
    fs::write(
        d.path().join("app.py"),
        "def outer():\n from b import run\n run()\n def run(): pass\n run()",
    )
    .unwrap();
    let snapshot = index(d.path());
    let g = snapshot.graph().unwrap();
    let outer = g.definitions().find(|(_, f)| f.name == "outer").unwrap().1;
    assert_eq!(g.function(outer.calls[0].to.unwrap()).label(), "run");
    assert_eq!(g.function(outer.calls[1].to.unwrap()).label(), "outer.run");
}

#[test]
fn rust_cfg_classifies_only_conditions_requiring_test() {
    let d = tempfile::tempdir().unwrap();
    fs::write(
        d.path().join("lib.rs"),
        r#"
 #[cfg(all(test, unix))] fn check(){}
 #[cfg(any(unix,test))] fn prod(){}
 #[cfg(all(feature="test",unix))] fn feature(){}
 #[cfg(not(test))] fn release(){}
 #[cfg(any(all(test,unix),all(test,windows)))] fn both(){}
 "#,
    )
    .unwrap();
    let snapshot = index(d.path());
    let names: Vec<_> = snapshot
        .graph()
        .unwrap()
        .definitions()
        .filter(|(_, f)| f.test)
        .map(|(_, f)| f.name.as_str())
        .collect();
    assert_eq!(names, ["check", "both"]);
}

#[test]
fn nested_imports_keep_sibling_paths_and_long_patterns_keep_both_ends() {
    let d = tempfile::tempdir().unwrap();
    let root = d.path().canonicalize().unwrap();
    let levels = 400;
    let branches = (0..400)
        .map(|i| format!("Choice::V{i}"))
        .collect::<Vec<_>>()
        .join(" | ");
    let source = format!(
        "use crate::{{{}leaf{},sibling}};\nfn run(x:Choice){{match x{{{branches}=> apply()}}}}",
        "part::{".repeat(levels),
        "}".repeat(levels)
    );
    fs::write(root.join("lib.rs"), source).unwrap();
    let index = codegraph::Index::isolated(&root).unwrap();
    let relations = &index.graph().unwrap().files[0].relations;
    for (symbol, detail) in [
        ("leaf", format!("crate::{}leaf", "part::".repeat(levels))),
        ("sibling", "crate::sibling".to_owned()),
    ] {
        assert!(
            relations
                .iter()
                .any(|r| r.kind == "import" && r.symbol == symbol && r.detail == detail)
        );
    }
    let matches: Vec<_> = relations
        .iter()
        .filter(|r| r.kind == "match")
        .map(|r| r.symbol.as_str())
        .collect();
    assert_eq!(matches.len(), 400);
    assert_eq!((matches[0], matches[399]), ("Choice.V0", "Choice.V399"));
}

#[test]
fn repeated_names_respect_rust_binding_positions() {
    let d = tempfile::tempdir().unwrap();
    let root = d.path().canonicalize().unwrap();
    let calls = "other();".repeat(128);
    fs::write(
        root.join("lib.rs"),
        format!("fn act(){{}} fn run(){{act();{calls}let act=||{{}}; act();}}"),
    )
    .unwrap();
    let index = codegraph::Index::isolated(&root).unwrap();
    let g = index.graph().unwrap();
    let f = g.definitions().find(|(_, f)| f.name == "run").unwrap().1;
    let sites: Vec<_> = f
        .calls
        .iter()
        .filter(|c| c.name == "act")
        .map(|c| c.to.is_some())
        .collect();
    assert_eq!(sites, [true, false]);
}

#[test]
fn fresh_global_config_enables_agent_and_local_config_inherits() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path();
    fs::write(p.join("lib.rs"), "fn leaf(){}\nfn run(){leaf();}").unwrap();
    assert!(
        cli(p)
            .args(["init", "--index-only"])
            .status()
            .unwrap()
            .success()
    );
    let global = p.join(".config/codegraph/config.toml");
    let local = p.join(".codegraph/config.toml");
    for file in [&global, &local] {
        let contents = fs::read_to_string(file).unwrap();
        let table = contents.parse::<toml::Table>().unwrap();
        let sections = if file == &local {
            vec![
                "rust-native",
                "rust-dynamic",
                "rust-lsp",
                "python-native",
                "python-dynamic",
                "python-lsp",
                "javascript-lsp",
                "swift-lsp",
                "html-lsp",
                "css-lsp",
                "dart-native",
                "dart-dynamic",
                "dart-lsp",
                "logging",
                "journal",
                "session",
                "index",
                "exclude",
            ]
        } else {
            vec![
                "rust-native",
                "rust-dynamic",
                "rust-lsp",
                "python-native",
                "python-dynamic",
                "python-lsp",
                "javascript-lsp",
                "swift-lsp",
                "html-lsp",
                "css-lsp",
                "dart-native",
                "dart-dynamic",
                "dart-lsp",
                "logging",
                "journal",
                "session",
                "exclude",
            ]
        };
        assert!(contents.contains("agent ="));
        assert_eq!(table["config_version"].as_integer(), Some(13));
        if file == &global {
            assert_eq!(
                table["global"].get("agent").and_then(toml::Value::as_bool),
                Some(true)
            );
            assert_eq!(table.len(), sections.len() + 9);
        } else {
            assert!(contents.lines().any(|line| line == "# agent = true"));
            assert!(table["global"].as_table().unwrap().is_empty());
            assert_eq!(table.len(), sections.len() + 9);
        }
        assert!(table.get("analysis").is_none());
        for lang in [
            "rust",
            "swift",
            "python",
            "javascript",
            "html",
            "css",
            "dart",
        ] {
            if file == &global {
                assert_eq!(table[lang]["mode"].as_str(), Some("syntax"));
                assert_eq!(table[lang]["dynamic_fallback"].as_bool(), Some(false));
            } else {
                assert!(table[lang].as_table().unwrap().is_empty());
            }
        }
        for section in sections {
            assert!(table[section].as_table().unwrap().is_empty());
        }
    }
    let query = |args: &[&str]| {
        let out = cli(p).args(["impact", "leaf"]).args(args).output().unwrap();
        assert!(out.status.success(), "{out:?}");
        String::from_utf8(out.stdout).unwrap()
    };
    assert!(query(&[]).contains("1 fn leaf()"));
    assert!(!query(&["--no-agent"]).contains("1 fn leaf()"));
    fs::write(&global, "agent = true").unwrap();
    assert!(query(&[]).contains("1 fn leaf()"));
    assert!(query(&["--json"]).starts_with('{'));
    fs::write(&local, "agent = false").unwrap();
    assert!(!query(&[]).contains("1 fn leaf()"));
    assert!(query(&["--agent"]).contains("1 fn leaf()"));
}

#[test]
fn init_ignores_legacy_settings_and_preserves_old_files() {
    let d = tempfile::tempdir().unwrap();
    let global = d.path().join(".config/codegraph");
    fs::create_dir_all(&global).unwrap();
    let old = "prefer_project_tsc=false\n[logging]\nenabled=true\ndirectory='~/old'\n";
    fs::write(global.join("servers.toml"), old).unwrap();
    let local = d.path().join(".codegraph");
    use std::os::unix::fs::DirBuilderExt;
    fs::DirBuilder::new().mode(0o700).create(&local).unwrap();
    fs::write(local.join("servers.toml"), "invalid = [").unwrap();
    fs::write(d.path().join("main.rs"), "fn main(){}").unwrap();
    let before = cli(d.path()).args(["doctor", "--json"]).output().unwrap();
    let info: serde_json::Value =
        serde_json::from_slice(&before.stdout).unwrap_or_else(|_| panic!("{before:?}"));
    assert_eq!(info["logging"], false);

    assert!(
        cli(d.path())
            .args(["init", "--index-only"])
            .status()
            .unwrap()
            .success()
    );
    let table = fs::read_to_string(global.join("config.toml"))
        .unwrap()
        .parse::<toml::Table>()
        .unwrap();
    assert!(table["javascript-lsp"].get("prefer_project_tsc").is_none());
    assert!(table["logging"].as_table().unwrap().is_empty());
    assert_eq!(table["global"]["agent"].as_bool(), Some(true));
    let project = fs::read_to_string(local.join("config.toml"))
        .unwrap()
        .parse::<toml::Table>()
        .unwrap();
    assert!(!project.contains_key("agent"));
    assert_eq!(
        fs::read_to_string(local.join("servers.toml")).unwrap(),
        "invalid = ["
    );
    assert_eq!(
        fs::read_to_string(global.join("servers.toml")).unwrap(),
        old
    );
}

#[test]
fn inline_imports_do_not_fall_back_to_file_level_functions() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    fs::create_dir(p.join("src")).unwrap();
    fs::write(
        p.join("src/lib.rs"),
        r#"
        fn save(){}
        fn outer(){ save(); }
        mod nested { use other::{save, handle as save_as}; fn wrong(){save(); save_as();} }
        fn save_as(){}
        mod sibling { use super::save; fn correct(){save();} }
        mod alias { use super::save as persist; fn good(){persist();} }
    "#,
    )
    .unwrap();
    let mut actual = pairs(p);
    actual.sort();
    assert_eq!(
        actual,
        [
            ("correct".into(), "save".into()),
            ("good".into(), "save".into()),
            ("outer".into(), "save".into())
        ]
    );
}

#[test]
fn python_loop_bindings_shadow_calls_in_the_function_only() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    fs::write(
        p.join("sample.py"),
        r#"
def work(): pass
def direct(): work()
def run(items):
    for work in items: work()
    work()
def nested(items):
    if items:
        for _, work in items: work()
    work()
def attribute(obj, items):
    for obj.work in items: work()
"#,
    )
    .unwrap();
    let mut actual = pairs(p);
    actual.sort();
    assert_eq!(
        actual,
        [
            ("attribute".into(), "work".into()),
            ("direct".into(), "work".into())
        ]
    );
}

#[test]
fn stale_templates_refresh_on_first_use_without_overwriting_values() {
    use std::os::unix::fs::MetadataExt;
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path();
    fs::write(p.join("app.py"), "def hello(): pass").unwrap();
    assert!(
        cli(p)
            .args(["init", "--index-only"])
            .output()
            .unwrap()
            .status
            .success()
    );
    let global = p.join(".config/codegraph/config.toml");
    let local = p.join(".codegraph/config.toml");
    let lines = "# keep this note\npython = [\n  'python3', # custom\n  'mine.py'\n]\nagent=false # exact\n[journal]\nenabled = true # custom journal\n[idle_timeout]\npython=17\n";
    fs::write(&global, lines).unwrap();
    fs::write(
        &local,
        "config_version=0\n# [logging]\n[session]\nhook_timeout_minutes=12\n",
    )
    .unwrap();
    let check = || cli(p).args(["index", "--syntax-only"]).output().unwrap();
    let out = check();
    assert!(out.status.success(), "{out:?}");
    let text = fs::read_to_string(&global).unwrap();
    let migrated = lines
        .replace("python = [", "command = [")
        .replace("[idle_timeout]\npython=17", "[python]\nidle_timeout=17");
    for line in migrated.lines() {
        assert!(text.lines().any(|v| v == line), "{line}: {text}");
    }
    assert!(!text.contains("# command = [\"ty\""));
    let parsed = text.parse::<toml::Table>().unwrap();
    assert_eq!(parsed["python-lsp"]["command"][1].as_str(), Some("mine.py"));
    assert_eq!(parsed["python-lsp"]["idle_timeout"].as_integer(), Some(17));
    assert!(
        fs::read_to_string(&local)
            .unwrap()
            .contains("hook_timeout_minutes=12")
    );
    for f in [&global, &local] {
        let text = fs::read_to_string(f).unwrap();
        assert!(text.contains("\n\n# Codegraph manages this version. Do not change it manually.\nconfig_version = 13\n"), "{text}");
        let key = "# idle_timeout = 1800";
        assert!(text.lines().any(|l| l == key), "{text}");
        let uncommented = text.replace(key, &key[2..]).parse::<toml::Table>().unwrap();
        assert_eq!(
            uncommented["rust-lsp"]["idle_timeout"].as_integer(),
            Some(1800)
        );
        let before = f.metadata().unwrap().ino();
        assert!(check().status.success());
        assert_eq!(before, f.metadata().unwrap().ino());
    }
    for invalid in ["config_version=999\nagent=true", "agent = [", "typo = 7"] {
        fs::write(&local, invalid).unwrap();
        assert!(!check().status.success());
        assert_eq!(fs::read_to_string(&local).unwrap(), invalid);
    }
}
#[test]
fn init_progress_matches_work_and_keeps_json_clean() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path();
    fs::write(p.join("lib.rs"), "fn hello(){}").unwrap();
    let run = |extra: &[&str]| {
        cli(p)
            .args(["init", "--index-only"])
            .args(extra)
            .output()
            .unwrap()
    };
    let out = run(&[]);
    assert!(out.status.success(), "{out:?}");
    let log = String::from_utf8(out.stderr).unwrap();
    let mut lines = log.lines();
    for stage in [
        "Initialization started",
        "Preparing project storage and settings",
        "Installing project skill",
        "Building source index",
        "Initialization complete",
    ] {
        assert!(lines.any(|l| l == format!("[Codegraph] {stage}")), "{log}");
    }
    let out = run(&["--no-skill"]);
    assert!(!String::from_utf8_lossy(&out.stderr).contains("skill"));
    let out = run(&["--json"]);
    assert!(out.stderr.is_empty(), "{out:?}");
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&out.stdout).unwrap()["ready"],
        true
    );
}

#[test]
fn migration_ignores_explicit_and_safe_settings_then_handles_concurrent_clients() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path();
    fs::write(p.join("lib.rs"), "fn leaf(){}\nfn caller(){leaf();}").unwrap();
    assert!(
        cli(p)
            .args(["init", "--index-only", "--no-skill"])
            .output()
            .unwrap()
            .status
            .success()
    );
    let local = p.join(".codegraph/config.toml");
    let global = p.join(".config/codegraph/config.toml");
    let explicit = p.join("manual.toml");
    let old = "# config_version = 1\r\nagent = false # mine\r\nlogging.enabled = false\r\n";
    for f in [&local, &global, &explicit] {
        fs::write(f, old).unwrap();
    }
    let safe = cli(p).args(["callers", "leaf", "--safe"]).output().unwrap();
    assert!(safe.status.success(), "{safe:?}");
    let one = cli(p)
        .args(["doctor", "--config", "manual.toml", "--json"])
        .output()
        .unwrap();
    assert!(
        serde_json::from_slice::<serde_json::Value>(&one.stdout).is_ok(),
        "{one:?}"
    );
    for f in [&local, &global, &explicit] {
        assert_eq!(fs::read_to_string(f).unwrap(), old);
    }
    let children: Vec<_> = (0..4)
        .map(|_| {
            cli(p)
                .args(["index", "--syntax-only"])
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .spawn()
                .unwrap()
        })
        .collect();
    for child in children {
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success(), "{out:?}");
    }
    for f in [&local, &global] {
        let updated = fs::read_to_string(f).unwrap();
        assert!(updated.contains("config_version = 13\r\n"));
        assert!(updated.contains("agent = false # mine\r\n"));
        assert!(updated.contains("logging.enabled = false\r\n"));
        assert!(!updated.contains("[logging]"));
    }
    assert_eq!(fs::read_to_string(&explicit).unwrap(), old);
}

#[test]
fn swift_settings_upgrade_preserves_server_command_and_rejects_invalid_cache_options() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let file = root.join(".config/codegraph/config.toml");
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(
        &file,
        "config_version=1\nswift = [\n 'my-lsp', '--flag'\n] # mine\n",
    )
    .unwrap();
    let check = || cli(root).args(["index", "--syntax-only"]).output().unwrap();
    let out = check();
    assert!(out.status.success(), "{out:?}");
    let text = fs::read_to_string(&file).unwrap();
    let table: toml::Table = text.parse().unwrap();
    assert_eq!(table["swift-lsp"]["command"][1].as_str(), Some("--flag"));
    assert!(text.contains("# mine") && text.contains("# module_cache_dir"));
    for bad in [
        "module_cache='other'",
        "module_cache_dir='relative'",
        "module_cache_dir=2",
        "optimize_modules='yes'",
        "command=[]",
    ] {
        let invalid = format!("[swift]\n{bad}");
        fs::write(&file, &invalid).unwrap();
        assert!(!check().status.success(), "{bad}");
        assert_eq!(fs::read_to_string(&file).unwrap(), invalid);
    }
}

#[test]
fn version_two_groups_shared_server_and_keeps_trust_global() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let file = root.join(".config/codegraph/config.toml");
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(
        &file,
        r#"config_version = 2
agent = false
typescript = ["my-tsc", "--lsp"] # shared
prefer_project_tsc = false
trusted_projects = ["/example"]
idle_timeout.typescript = 61
idle_timeout.swift = 17
[swift]
module_cache = "project"
"#,
    )
    .unwrap();
    let init = || {
        cli(root)
            .args(["init", "--index-only", "--no-skill"])
            .output()
            .unwrap()
    };
    let result = init();
    assert!(result.status.success(), "{result:?}");
    let local = root.join(".codegraph/config.toml");
    for path in [&file, &local] {
        let text = fs::read_to_string(path).unwrap();
        for block in text.split("\n\n").skip(1).filter(|s| !s.trim().is_empty()) {
            let mut lines = block.lines();
            let first = lines.next().unwrap();
            let description = if first.starts_with('[') {
                lines.next().unwrap()
            } else {
                first
            };
            assert!(
                description.starts_with("# ") && !description.contains(" = "),
                "{block}"
            );
            assert!(block.lines().last().unwrap().contains(" = "), "{block}");
        }
    }
    let text = fs::read_to_string(&file).unwrap();
    assert!(text.contains("command = [\"my-tsc\", \"--lsp\"] # shared"));
    let table: toml::Table = text.parse().unwrap();
    assert_eq!(table["global"]["agent"].as_bool(), Some(false));
    assert!(table.get("typescript").is_none() && table.get("idle_timeout").is_none());
    let js = &table["javascript-lsp"];
    assert_eq!(js["idle_timeout"].as_integer(), Some(61));
    assert_eq!(js["prefer_project_tsc"].as_bool(), Some(false));
    assert_eq!(js["trusted_projects"][0].as_str(), Some("/example"));
    assert_eq!(table["swift-lsp"]["idle_timeout"].as_integer(), Some(17));
    assert_eq!(table["swift-lsp"]["module_cache"].as_str(), Some("project"));
    assert!(init().status.success());
    fs::write(&local, "[javascript]\ntrusted_projects = ['/example']").unwrap();
    assert!(!init().status.success());
}

#[test]
fn rust_root_alias_and_typed_calls_preserve_targets_and_shadowing() {
    let d = tempfile::tempdir().unwrap();
    let root = d.path();
    fs::create_dir(root.join("src")).unwrap();
    fs::write(root.join("src/lib.rs"),"mod a; mod b; use a::work as run; use a::Item as Store; fn entry(x:&a::Item){run(); x.save(); Store::new(); let x=unknown(); x.save();}").unwrap();
    fs::write(
        root.join("src/a.rs"),
        "pub fn work(){} pub struct Item; impl Item{pub fn save(&self){work()} pub fn new(){}}",
    )
    .unwrap();
    fs::write(
        root.join("src/b.rs"),
        "pub fn work(){} pub struct Item; impl Item{pub fn save(&self){}}",
    )
    .unwrap();
    let snapshot = index(root);
    let graph = snapshot.graph().unwrap();
    let (_, entry) = graph
        .definitions()
        .find(|(_, f)| f.name == "entry")
        .unwrap();
    let resolved: Vec<_> = entry
        .calls
        .iter()
        .filter_map(|c| c.to)
        .map(|id| {
            (
                graph.files[id.0].path.to_str().unwrap(),
                graph.function(id).name.as_str(),
            )
        })
        .collect();
    assert_eq!(
        resolved,
        [
            ("src/a.rs", "work"),
            ("src/a.rs", "save"),
            ("src/a.rs", "new")
        ]
    );
}

#[test]
fn syntax_defaults_are_independent_of_server_commands_and_other_languages() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    for (file, code) in [
        ("lib.rs", "fn rust(){}"),
        ("a.py", "def py(): pass"),
        ("a.ts", "function ts(){}"),
        ("a.swift", "func swift(){}"),
    ] {
        fs::write(p.join(file), code).unwrap();
    }
    let status = |args: &[&str]| {
        let result = cli(p)
            .args(["status", "--json"])
            .args(args)
            .output()
            .unwrap();
        assert!(result.status.success(), "{result:?}");
        serde_json::from_slice::<serde_json::Value>(&result.stdout).unwrap()["analysis"].clone()
    };
    let defaults = status(&[]);
    for lang in ["rust", "swift", "python", "typescript"] {
        assert_eq!(defaults[lang]["configured"], "syntax", "{defaults}");
        assert_eq!(defaults[lang]["effective"], "syntax");
        assert_eq!(defaults[lang]["dynamic_fallback"], false);
    }
    let config = p.join("custom.toml");
    fs::write(
        &config,
        "[rust]\ncommand=['python3','-c','open(\"ran\",\"w\").close()']\n",
    )
    .unwrap();
    let args = ["--config", "custom.toml"];
    assert_eq!(status(&args), defaults);
    let out = cli(p).arg("index").args(args).output().unwrap();
    assert!(out.status.success(), "{out:?}");
    assert!(!p.join("ran").exists());
    fs::write(
        &config,
        "[swift]\nmode='indexed'\n[swift-lsp]\nenabled=true\ncommand=['python3']\n[python]\nmode='dynamic'\n[python-lsp]\nenabled=true\ncommand=['python3']",
    )
    .unwrap();
    let override_modes = status(&args);
    assert_eq!(override_modes["swift"]["effective"], "indexed");
    assert_eq!(override_modes["python"]["effective"], "dynamic");
    assert_eq!(override_modes["rust"], defaults["rust"]);
    assert_eq!(override_modes["typescript"], defaults["typescript"]);
}

#[test]
fn split_language_sections_preserve_settings_and_inheritance() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path();
    let global = p.join(".config/codegraph/config.toml");
    let local = p.join(".codegraph/config.toml");
    fs::create_dir_all(global.parent().unwrap()).unwrap();
    fs::create_dir(local.parent().unwrap()).unwrap();
    fs::set_permissions(local.parent().unwrap(), fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(
        &global,
        r#"config_version = 4
[rust]
command = ["custom"] # binary
idle_timeout = 121
[swift]
module_cache = "project"
[analysis.rust]
mode = "indexed" # retain
dynamic_fallback = true
servers = ["rust-analyzer"]
[analysis.typescript]
mode = "dynamic"
"#,
    )
    .unwrap();
    fs::write(&local,"config_version = 4\n[analysis.rust]\ndynamic_fallback = false # local\n[analysis.swift]\nlsp = 'index' # old lsp\n").unwrap();
    fs::set_permissions(&local, fs::Permissions::from_mode(0o600)).unwrap();
    let run = || cli(p).args(["index", "--syntax-only"]).output().unwrap();
    let out = run();
    assert!(out.status.success(), "{out:?}");
    let text = fs::read_to_string(&global).unwrap();
    let project = fs::read_to_string(&local).unwrap();
    assert!(text.contains("# binary") && text.contains("# retain"));
    assert!(project.contains("# old lsp") && project.contains("# local"));
    let g = text.parse::<toml::Table>().unwrap();
    let l = project.parse::<toml::Table>().unwrap();
    assert!(!g.contains_key("analysis") && !l.contains_key("analysis"));
    assert_eq!(g["rust"]["mode"].as_str(), Some("indexed"));
    assert_eq!(g["rust"]["dynamic_fallback"].as_bool(), Some(true));
    assert_eq!(g["rust-lsp"]["command"][0].as_str(), Some("custom"));
    assert_eq!(g["rust-lsp"]["servers"][0].as_str(), Some("rust-analyzer"));
    assert_eq!(g["rust-lsp"]["idle_timeout"].as_integer(), Some(121));
    assert_eq!(g["swift-lsp"]["module_cache"].as_str(), Some("project"));
    assert_eq!(g["javascript"]["mode"].as_str(), Some("dynamic"));
    assert!(l["rust"].get("mode").is_none());
    assert_eq!(l["rust"]["dynamic_fallback"].as_bool(), Some(false));
    let out = cli(p).args(["status", "--json"]).output().unwrap();
    let status = serde_json::from_slice::<serde_json::Value>(&out.stdout).unwrap();
    for (lang, mode) in [
        ("rust", "indexed"),
        ("swift", "indexed"),
        ("typescript", "dynamic"),
        ("python", "syntax"),
    ] {
        assert_eq!(status["analysis"][lang]["configured"], mode, "{status}");
        assert_eq!(status["analysis"][lang]["effective"], "syntax", "{status}");
    }
    assert!(run().status.success());
    assert_eq!(text, fs::read_to_string(global).unwrap());
    assert_eq!(project, fs::read_to_string(local).unwrap());
}

#[test]
fn server_opt_in_requires_both_keys_even_with_dynamic_fallback() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path();
    fs::write(p.join("lib.rs"), "fn leaf(){} fn caller(){leaf()}").unwrap();
    let file = p.join("explicit.toml");
    let command = r#"command = ["python3","-c","open('launched','w').close()"]"#;
    for (mode, settings, expected) in [
        ("dynamic", String::new(), "syntax"),
        ("dynamic", command.into(), "syntax"),
        ("indexed", "enabled=true".into(), "syntax"),
        (
            "dynamic",
            "enabled=true\ncommand=['./missing']".into(),
            "syntax",
        ),
        ("indexed", format!("enabled=false\n{command}"), "syntax"),
        ("syntax", format!("enabled=true\n{command}"), "syntax"),
        ("indexed", format!("enabled=true\n{command}"), "dynamic"),
        ("dynamic", format!("enabled=true\n{command}"), "dynamic"),
    ] {
        let mut text = String::new();
        for name in [
            "rust",
            "javascript",
            "python",
            "swift",
            "html",
            "css",
            "dart",
        ] {
            text.push_str(&format!(
                "[{name}]\nmode='{mode}'\ndynamic_fallback=true\n[{name}-lsp]\n{settings}\n"
            ));
        }
        fs::write(&file, text).unwrap();
        let run = |op| {
            cli(p)
                .args(["--config", "explicit.toml", op, "--json"])
                .output()
                .unwrap()
        };
        let status = run("status");
        let data: serde_json::Value = serde_json::from_slice(&status.stdout).unwrap();
        for lang in [
            "rust",
            "typescript",
            "python",
            "swift",
            "html",
            "css",
            "dart",
        ] {
            assert_eq!(data["analysis"][lang]["configured"], mode, "{status:?}");
            assert_eq!(data["analysis"][lang]["effective"], expected, "{status:?}");
        }
        if expected == "syntax" {
            let out = cli(p)
                .args(["--config", "explicit.toml", "index"])
                .output()
                .unwrap();
            assert!(out.status.success(), "{out:?}");
            assert!(!p.join("launched").exists());
        }
    }
}

#[test]
fn local_disable_overrides_global_command_and_enabled_flag() {
    use std::os::unix::fs::PermissionsExt;
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    let global = p.join(".config/codegraph/config.toml");
    let local = p.join(".codegraph/config.toml");
    fs::create_dir_all(global.parent().unwrap()).unwrap();
    fs::create_dir(local.parent().unwrap()).unwrap();
    fs::set_permissions(local.parent().unwrap(), fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(&global,"config_version=5\n[rust]\nmode='dynamic'\n[rust-lsp]\ncommand=['python3']\nenabled=true # keep\n").unwrap();
    for (key, expected) in [
        ("# enabled = true", "dynamic"),
        ("enabled=false", "syntax"),
        ("enabled=true", "dynamic"),
    ] {
        fs::write(&local, format!("[rust-lsp]\n{key}\n")).unwrap();
        fs::set_permissions(&local, fs::Permissions::from_mode(0o600)).unwrap();
        let out = cli(p).args(["index", "--syntax-only"]).output().unwrap();
        assert!(out.status.success(), "{out:?}");
        let out = cli(p).args(["status", "--json"]).output().unwrap();
        let data: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(data["analysis"]["rust"]["effective"], expected);
        assert!(
            fs::read_to_string(&global)
                .unwrap()
                .contains("enabled=true # keep")
        );
    }
}
