use serde_json::Value;
use std::{fs, process::Command};
use tempfile::TempDir;

const REGISTRY: &str =
    "fn main() { app.invoke_handler(tauri::generate_handler![commands::read_data]); }";
const HANDLER: &str = "#[tauri::command]\npub async fn read_data() {}";
const UI: &str = r#"import { invoke as call } from '@tauri-apps/api/core';
export const load = () =>
    call<string>("read_data");
"#;
struct App(TempDir);
impl App {
    fn new() -> Self {
        let app = Self(tempfile::tempdir().unwrap());
        app.write("src-tauri/src/main.rs", REGISTRY);
        app.write("src-tauri/src/commands/mod.rs", HANDLER);
        app.write("src/api.ts", UI);
        app
    }
    fn write(&self, name: &str, text: &str) {
        let p = self.0.path().join(name);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, text).unwrap();
    }
    fn ipc(&self, args: &[&str]) -> Value {
        let output = Command::new(env!("CARGO_BIN_EXE_codegraph"))
            .env("TMPDIR", self.0.path())
            .current_dir(self.0.path())
            .env("HOME", self.0.path())
            .args(["ipc", "--json"])
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        serde_json::from_slice(&output.stdout).unwrap()
    }
}

#[test]
fn ipc_resolves_alias_and_reports_all_three_sites_with_context() {
    let app = App::new();
    let result = app.ipc(&["load", "--context", "1"]);
    let row = &result["rows"][0];
    assert_eq!(row["site"], "src/api.ts:3:5");
    assert_eq!(row["tauri"]["command"], "read_data");
    assert_eq!(
        row["tauri"]["definition"],
        "src-tauri/src/commands/mod.rs:2:14"
    );
    assert!(
        row["tauri"]["registration"]
            .as_str()
            .unwrap()
            .starts_with("src-tauri/src/main.rs:1:")
    );
    assert_eq!(
        result["context"]["src/api.ts"]["2"],
        "export const load = () =>"
    );
    assert_eq!(app.ipc(&["read_data"])["rows"][0]["symbol"], "load");
}

#[test]
fn editing_or_removing_any_endpoint_invalidates_old_edges() {
    let app = App::new();
    assert_eq!(app.ipc(&[])["rows"][0]["kind"], "ipc");
    for (file, old, new) in [
        ("src-tauri/src/main.rs", REGISTRY, "fn main() {}"),
        (
            "src-tauri/src/commands/mod.rs",
            HANDLER,
            "pub fn read_data() {}",
        ),
        ("src/api.ts", UI, "export const load = () => {};"),
    ] {
        app.write(file, new);
        assert_eq!(app.ipc(&[])["rows"][0]["kind"], "none");
        app.write(file, old);
        assert_eq!(app.ipc(&[])["rows"][0]["kind"], "ipc");
    }
    fs::remove_file(app.0.path().join("src/api.ts")).unwrap();
    assert_eq!(app.ipc(&[])["rows"][0]["kind"], "none");
}
#[test]
fn unrelated_dynamic_and_shadowed_calls_are_excluded() {
    let app = App::new();
    app.write(
        "src/api.ts",
        r#"import {invoke} from "@tauri-apps/api/core";
    // invoke('read_data')
    const stray = "invoke('read_data')";
    invoke(command);
    invoke('read_' + 'data');
    invoke('unregistered');
    function shadow(invoke: Function){invoke("read_data");}
    function local(){ const invoke = console.log; invoke("read_data"); }
    "#,
    );
    app.write(
        "src/unrelated.ts",
        "import {invoke} from 'other';invoke('read_data');",
    );
    app.write(
        "src-tauri/src/more.rs",
        "#[tauri::command] fn unregistered() {}",
    );
    assert_eq!(app.ipc(&[])["rows"][0]["kind"], "none");
}

#[test]
fn nested_app_commands_and_ambiguous_definitions_do_not_cross() {
    let app = App::new();
    app.write("nested/src/api.ts", UI);
    app.write("nested/src-tauri/src/main.rs", REGISTRY);
    app.write("nested/src-tauri/src/commands.rs", HANDLER);
    let rows = app.ipc(&[])["rows"].as_array().unwrap().clone();
    assert_eq!(rows.len(), 2);
    for row in rows {
        assert_eq!(
            row["site"].as_str().unwrap().starts_with("nested/"),
            row["tauri"]["definition"]
                .as_str()
                .unwrap()
                .starts_with("nested/")
        );
    }
    app.write("src-tauri/src/commands.rs", HANDLER);
    let result = app.ipc(&[]);
    assert_eq!(result["rows"].as_array().unwrap().len(), 1);
    assert_eq!(result["rows"][0]["site"], "nested/src/api.ts:3:5");
}

#[test]
fn ipc_budget_includes_later_targets() {
    let app = App::new();
    app.write("src/other.ts", &UI.replace("load", "reload"));
    let out = Command::new(env!("CARGO_BIN_EXE_codegraph"))
        .env("TMPDIR", app.0.path())
        .current_dir(app.0.path())
        .env("HOME", app.0.path())
        .args(["ipc", "read_data", "reload", "--max-results", "2", "--json"])
        .output()
        .unwrap();
    let result: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(result["rows"][1]["target"], "reload");
    assert_eq!(result["omitted"], 1);
}

#[test]
fn destructured_invoke_is_not_a_tauri_call() {
    let app = App::new();
    app.write("src/api.ts","import {invoke} from '@tauri-apps/api/core'; function load(obj){const {invoke}=obj;invoke('read_data')}");
    assert_eq!(app.ipc(&[])["rows"][0]["kind"], "none");
}

#[test]
fn empty_nested_app_blocks_parent_commands_and_relinks_on_removal() {
    let app = App::new();
    app.write("nested/src/api.ts", UI);
    assert_eq!(app.ipc(&[])["rows"].as_array().unwrap().len(), 2);
    let nested = app.0.path().join("nested/src-tauri");
    fs::create_dir(&nested).unwrap();
    assert_eq!(app.ipc(&[])["rows"].as_array().unwrap().len(), 1);
    app.write("nested/src-tauri/main.rs", "fn main(){}");
    assert_eq!(app.ipc(&[])["rows"].as_array().unwrap().len(), 1);
    fs::remove_file(nested.join("main.rs")).unwrap();
    fs::remove_dir(nested).unwrap();
    assert_eq!(app.ipc(&[])["rows"].as_array().unwrap().len(), 2);
}

#[test]
fn renaming_command_requires_all_three_sites() {
    let app = App::new();
    assert_eq!(app.ipc(&[])["rows"][0]["kind"], "ipc");
    for (file, text) in [
        ("src-tauri/src/commands/mod.rs", HANDLER),
        ("src-tauri/src/main.rs", REGISTRY),
        ("src/api.ts", UI),
    ] {
        app.write(file, &text.replace("read_data", "read_fresh"));
        assert_eq!(app.ipc(&["read_data"])["rows"][0]["kind"], "none");
    }
    assert_eq!(app.ipc(&["read_fresh"])["rows"][0]["symbol"], "load");
}

#[test]
fn agent_callers_preserve_ipc_registration_and_definition() {
    let app = App::new();
    let output = Command::new(env!("CARGO_BIN_EXE_codegraph"))
        .current_dir(app.0.path())
        .env("HOME", app.0.path())
        .env("TMPDIR", app.0.path())
        .args([
            "callers",
            "read_data",
            "--agent",
            "--safe",
            "--max-tokens",
            "120",
        ])
        .output()
        .unwrap();
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(
        text.contains("src/api.ts")
            && text.contains("src-tauri/src/commands/mod.rs:2:14")
            && text.contains("src-tauri/src/main.rs:1:"),
        "{text}"
    );
}

#[test]
fn constrained_impact_keeps_process_site_before_repeating_rust_signature() {
    let app = App::new();
    let name = "open_document_preview";
    for (file, text) in [("src-tauri/src/main.rs", REGISTRY), ("src/api.ts", UI)] {
        app.write(file, &text.replace("read_data", name));
    }
    app.write("src-tauri/src/commands/mod.rs","#[tauri::command]\npub fn open_document_preview(url:String) -> Result<(),String> {\nstd::process::Command::new(url).spawn();\nOk(())\n}");
    for flag in ["--no-agent", "--agent"] {
        let output = Command::new(env!("CARGO_BIN_EXE_codegraph"))
            .current_dir(app.0.path())
            .env("HOME", app.0.path())
            .env("TMPDIR", app.0.path())
            .args([
                "impact",
                name,
                flag,
                "--safe",
                "--effects",
                "--max-tokens",
                "120",
            ])
            .output()
            .unwrap();
        let text = String::from_utf8(output.stdout).unwrap();
        assert!(
            text.contains("process?") && text.contains("main.rs:1:") && text.len() <= 360,
            "{text}"
        );
    }
}

#[test]
fn outgoing_ipc_enters_the_registered_rust_body() {
    let app = App::new();
    app.write(
        "src-tauri/src/commands/mod.rs",
        "#[tauri::command]\npub async fn read_data() { helper(); }\nfn helper() {}",
    );
    for flag in ["--no-agent", "--agent"] {
        let output = Command::new(env!("CARGO_BIN_EXE_codegraph"))
            .current_dir(app.0.path())
            .env("HOME", app.0.path())
            .env("TMPDIR", app.0.path())
            .args(["callees", "load", flag, "--safe", "--depth", "2"])
            .output()
            .unwrap();
        let text = String::from_utf8(output.stdout).unwrap();
        assert!(
            text.contains("1→ipc")
                && text.contains("read_data")
                && text.contains("helper")
                && text.contains("main.rs:1:"),
            "{text}"
        );
    }
}

#[test]
fn namespace_calls_respect_shadowing_and_registration() {
    let app = App::new();
    app.write(
        "src/api.ts",
        r#"import * as core from '@tauri-apps/api/core';
export const load = () => core.invoke<string>("read_data");
function fake(core: any) { core.invoke("read_data"); }
function missing() { core.invoke("unregistered"); }"#,
    );
    let reply = app.ipc(&[]);
    let rows = reply["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["symbol"], "load");
}

#[test]
fn review_loop_shadows_invoke() {
    let app = App::new();
    app.write("src/api.ts",r#"import {invoke} from '@tauri-apps/api/core'; for(const invoke of handlers){invoke('read_data');}"#);
    assert_eq!(app.ipc(&[])["rows"][0]["kind"], "none");
}
#[test]
fn local_loop_and_named_expression_do_not_invoke_tauri() {
    let app = App::new();
    app.write(
        "src/api.ts",
        r#"import {invoke} from '@tauri-apps/api/core';
 for(let invoke = local; ready(); step()){invoke('read_data');}
 const f = function invoke(){ invoke('read_data'); };"#,
    );
    assert_eq!(app.ipc(&[])["rows"][0]["kind"], "none");
}

#[test]
fn custom_backend_scopes_and_forwarded_commands() {
    let app = App(tempfile::tempdir().unwrap());
    app.write(
        "engine/tauri.conf.json",
        r#"{"build":{"frontendDist":"../web/dist"}}"#,
    );
    app.write(
        "engine/src/main.rs",
        "fn main(){app.invoke_handler(tauri::generate_handler![api::tauri_fetch::fetch]);}",
    );
    app.write("shared/src/api.rs", "#[service_api] pub fn fetch() {}");
    app.write(
        "web/api.ts",
        r#"import { invoke as send } from '@tauri-apps/api/core';
export function request(command:string){return send(command)}
request('fetch');"#,
    );
    app.write(
        "other/api.ts",
        "import {invoke} from '@tauri-apps/api/core'; invoke('fetch');",
    );
    let rows = app.ipc(&[])["rows"].as_array().unwrap().clone();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["tauri"]["command"], "fetch");
    assert_eq!(rows[0]["site"], "web/api.ts:3:1");
    app.write(
        "engine/tauri.conf.json",
        r#"{"build":{"frontendDist":"../other/build"}}"#,
    );
    assert!(
        app.ipc(&[])["rows"][0]["site"]
            .as_str()
            .unwrap()
            .starts_with("other/")
    );
}

#[test]
fn shadowed_transport_does_not_authorize_a_wrapper() {
    let app = App::new();
    app.write(
        "src/api.ts",
        r#"import {invoke as send} from '@tauri-apps/api/core';
function request(cmd:string,send:Function){return send(cmd)}
request("read_data",console.log);"#,
    );
    assert_eq!(app.ipc(&[])["rows"][0]["kind"], "none");
}
#[test]
fn cargo_dependency_identifies_a_custom_host_without_config() {
    let app = App(tempfile::tempdir().unwrap());
    app.write("shell/Cargo.toml","[package]\nname='desktop'\nversion='1.0.0'\n[dependencies]\nruntime={ package='tauri', version='2.0.0' }");
    app.write("shell/src/main.rs", REGISTRY);
    app.write("shell/src/commands.rs", HANDLER);
    app.write("shell/web/api.ts", UI);
    app.write("other/web/api.ts", UI);
    let rows = app.ipc(&[])["rows"].as_array().unwrap().clone();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["site"], "shell/web/api.ts:3:5");
}
