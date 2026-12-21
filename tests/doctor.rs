use serde_json::Value;
use std::{fs, os::unix::fs::PermissionsExt, path::Path, process::Command};

fn cli(root: &Path, config: &str) -> Command {
    fs::write(root.join("settings.toml"), config).unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_codegraph"));
    cmd.current_dir(root)
        .env("HOME", root)
        .env("TMPDIR", root)
        .args(["--config", "settings.toml"]);
    cmd
}
fn doctor(cmd: &mut Command, flags: &[&str], ok: bool) -> Value {
    let out = cmd.args(["doctor", "--json"]).args(flags).output().unwrap();
    assert_eq!(out.status.code(), Some(if ok { 0 } else { 2 }), "{out:?}");
    serde_json::from_slice(&out.stdout).unwrap()
}
#[test]
fn disabled_lsp_is_visible_and_all_does_not_enable_it() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    fs::write(p.join("demo.py"), "pass").unwrap();
    let data = doctor(
        &mut cli(
            p,
            "[python]\nmode='indexed'\n[python-lsp]\ncommand=['sh','-c','touch started']",
        ),
        &["--all", "--check"],
        false,
    );
    let w = &data["workspaces"][0];
    assert_eq!(w["configured"], "indexed");
    assert_eq!(w["effective"], "syntax");
    assert_eq!(w["modes"]["indexed"], "disabled");
    assert_eq!(w["modes"]["syntax"], "verified");
    assert!(!p.join("started").exists());
    assert!(!p.join(".codegraph/cache/sources").exists());
}
#[test]
fn rust_worker_does_not_replace_the_toolchain() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    fs::write(p.join("lib.rs"), "fn f(){}").unwrap();
    let data = doctor(
        cli(p, "[rust]\nmode='native'")
            .env("PATH", p)
            .env("CODEGRAPH_NATIVE_RUST", "/bin/true"),
        &[],
        false,
    );
    assert_eq!(data["workspaces"][0]["effective"], "syntax");
    for key in ["cargo", "rustc", "Cargo.toml"] {
        assert!(
            data["workspaces"][0]["checks"]
                .as_array()
                .unwrap()
                .iter()
                .any(|v| v["name"] == key && v["status"] == "failed"),
            "{data}"
        );
    }
}
#[test]
fn native_probe_is_explicit_and_per_workspace() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    for name in ["good", "bad"] {
        let dir = p.join(name);
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("pyproject.toml"), "[project]\nname='demo'").unwrap();
        fs::write(dir.join("demo.py"), "pass").unwrap();
    }
    let bin = p.join("worker");
    fs::write(&bin,r#"#!/bin/sh
touch "$2/started"
case "$2" in */bad) exit 1;; esac
cat >/dev/null
echo '{"version":3,"language":"python","workspaces":[{"files":["demo.py"],"definitions":[],"sites":[],"partial":false}]}'
"#).unwrap();
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o700)).unwrap();
    let run = |flags: &[&str], ok| {
        doctor(
            cli(
                p,
                "[python]\nmode='dynamic'\n[python-dynamic]\nbackend='native'",
            )
            .env("CODEGRAPH_NATIVE_PYTHON", &bin),
            flags,
            ok,
        )
    };
    let data = run(&[], true);
    assert_eq!(data["workspaces"].as_array().unwrap().len(), 2);
    assert!(!p.join("good/started").exists());
    let data = run(&["--check"], false);
    let rows = data["workspaces"].as_array().unwrap();
    assert!(
        rows.iter()
            .any(|r| r["root"] == "bad" && r["effective"] == "syntax"),
        "{data}"
    );
    assert!(
        rows.iter().any(|r| r["root"] == "good"
            && r["effective"] == "dynamic"
            && r["backend"] == "native"
            && r["status"] == "verified"),
        "{data}"
    );
    assert!(p.join("good/started").exists());
}
#[test]
fn warning_on_implicit_downgrade_and_flag_validation() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    fs::write(p.join("demo.py"), "pass").unwrap();
    let out = cli(p, "[python]\nmode='indexed'")
        .arg("index")
        .output()
        .unwrap();
    assert!(out.status.success());
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("codegraph doctor"),
        "{out:?}"
    );
    assert!(
        !cli(p, "")
            .args(["index", "--check"])
            .output()
            .unwrap()
            .status
            .success()
    );
}

#[test]
fn live_check_requires_a_reply_and_never_logs_arguments() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    fs::write(p.join("sample.py"), "def f(): pass").unwrap();
    fs::write(
        p.join("peer"),
        r#"import sys,json,pathlib
while line:=sys.stdin.buffer.readline():
    n=int(line.split(b":")[1])
    sys.stdin.buffer.readline()
    msg=json.loads(sys.stdin.buffer.read(n))
    if 'id' not in msg:continue
    if msg['method']=='initialize':
        value={'capabilities':{'definitionProvider':True}}
    elif msg['method']=='textDocument/definition':
        pathlib.Path('probe').write_text('ok')
        if pathlib.Path('fail').exists():sys.exit(1)
        value=None
    else:break
    data=json.dumps({'jsonrpc':'2.0','id':msg['id'],'result':value}).encode()
    sys.stdout.buffer.write(b'Content-Length: %d\r\n\r\n'%len(data)+data)
    sys.stdout.buffer.flush()
"#,
    )
    .unwrap();
    let cfg = "[python]\nmode='indexed'\ndynamic_fallback=true\n[python-lsp]\nenabled=true\ncommand=['python3','peer','secret-value']";
    let info = doctor(&mut cli(p, cfg), &[], true);
    assert_eq!(info["workspaces"][0]["effective"], "dynamic");
    assert!(!p.join("probe").exists());
    let info = doctor(&mut cli(p, cfg), &["--check"], true);
    assert!(p.join("probe").exists());
    assert_eq!(info["workspaces"][0]["status"], "verified");
    fs::write(p.join("fail"), "").unwrap();
    let info = doctor(&mut cli(p, cfg), &["--check"], false);
    assert!(!info.to_string().contains("secret-value"));
    assert_eq!(info["workspaces"][0]["effective"], "syntax");
}
#[test]
fn selected_language_and_disabled_alternatives() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    fs::write(p.join("demo.py"), "pass").unwrap();
    fs::write(p.join("demo.rs"), "fn main(){}").unwrap();
    let info = doctor(
        &mut cli(p, "[rust]\nmode='native'"),
        &["--all", "--lang", "python"],
        true,
    );
    assert_eq!(info["workspaces"].as_array().unwrap().len(), 1);
    assert_eq!(info["workspaces"][0]["modes"]["indexed"], "disabled");
    assert_eq!(info["workspaces"][0]["effective"], "syntax");
}
#[test]
fn native_probe_rejects_invalid_inventory_without_refreshing_cache() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path();
    fs::write(p.join("demo.py"), "pass").unwrap();
    let bin = p.join("worker");
    fs::write(&bin,"#!/bin/sh\ncat >/dev/null\necho '{\"version\":3,\"language\":\"python\",\"workspaces\":[]}'\n").unwrap();
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o700)).unwrap();
    assert!(
        cli(p, "")
            .args(["init", "--index-only", "--no-skill"])
            .output()
            .unwrap()
            .status
            .success()
    );
    let cache = p.join(".codegraph/cache/sources");
    let before = fs::read(&cache).unwrap();
    let data = doctor(
        cli(p, "[python]\nmode='native'").env("CODEGRAPH_NATIVE_PYTHON", bin),
        &["--check"],
        false,
    );
    assert_eq!(data["workspaces"][0]["effective"], "syntax");
    assert_eq!(before, fs::read(cache).unwrap());
}
