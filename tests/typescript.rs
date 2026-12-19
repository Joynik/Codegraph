//! Exercise discovery through the CLI with an isolated PATH and no real language servers.
use std::{fs, os::unix::fs::PermissionsExt, process::Command};
use tempfile::TempDir;

struct Workspace(TempDir);

impl Workspace {
    fn new() -> Self {
        let w = Self(tempfile::tempdir().unwrap());
        w.write("app.ts", "function save(){}");
        w.write("config.toml", "");
        w.server("bin/typescript-language-server", "legacy", "");
        w
    }
    fn write(&self, path: &str, text: &str) {
        let settings;
        let text = if path == "config.toml" {
            let command = if text.contains("typescript=") {
                ""
            } else {
                "typescript=['tsc','--lsp','--stdio']\n"
            };
            settings = format!(
                "{command}analysis.typescript.mode='dynamic'\njavascript-lsp.enabled=true\n{text}"
            );
            &settings
        } else {
            text
        };
        let path = self.0.path().join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
    fn server(&self, path: &str, label: &str, version: &str) {
        self.write(
            path,
            &format!(
                r#"#!/bin/sh
if [ "$1" = "--version" ]; then
    echo "Version {version}"
    exit 0
fi
echo "{label} $*" > selected
exec /usr/bin/python3 -u -c '
import json,sys
stream=sys.stdin.buffer
while header:=stream.readline():
    n=int(header.split(b":")[1])
    assert stream.readline()==b"\r\n"
    req=json.loads(stream.read(n))
    if "id" not in req: continue
    result=dict(capabilities={{}}) if req["method"]=="initialize" else []
    msg=json.dumps(dict(jsonrpc="2.0",id=req["id"],result=result)).encode()
    sys.stdout.buffer.write(f"Content-Length: {{len(msg)}}\r\n\r\n".encode()+msg)
'
"#
            ),
        );
        fs::set_permissions(self.0.path().join(path), fs::Permissions::from_mode(0o755)).unwrap();
    }
    fn query(&self) -> std::process::Output {
        let root = self.0.path();
        Command::new(env!("CARGO_BIN_EXE_codegraph"))
            .current_dir(root)
            .env("HOME", root)
            .env("PATH", root.join("bin"))
            .env("TMPDIR", root)
            .args([
                "def",
                "app.ts:1:10",
                "--config",
                "config.toml",
                "--idle",
                "0",
                "--no-index",
            ])
            .output()
            .unwrap()
    }
    fn unavailable(&self) {
        let out = self.query();
        assert_eq!(out.status.code(), Some(1), "{out:?}");
        assert!(
            String::from_utf8_lossy(&out.stderr).contains("TypeScript 7"),
            "{out:?}"
        );
        assert!(!self.0.path().join("selected").exists());
    }
    fn selected(&self) -> String {
        let root = self.0.path();
        let out = self.query();
        assert!(out.status.success(), "{out:?}");
        fs::read_to_string(root.join("selected"))
            .unwrap()
            .trim()
            .into()
    }
}

#[test]
fn project_native_wins_unless_disabled() {
    let w = Workspace::new();
    w.server("bin/tsc", "system", "7.0.2");
    assert_eq!(w.selected(), "system --lsp --stdio");
    w.server("node_modules/.bin/tsc", "project", "7.1.0");
    w.write(
        "node_modules/typescript/package.json",
        r#"{"version":"7.1.0"}"#,
    );
    assert_eq!(w.selected(), "system --lsp --stdio");
    let trust = format!(
        "trusted_projects=['{}']",
        w.0.path().canonicalize().unwrap().display()
    );
    w.write("config.toml", &trust);
    assert_eq!(w.selected(), "project --lsp --stdio");
    w.write(
        "config.toml",
        &format!("{trust}\ntypescript=['tsc','--stdio']"),
    );
    assert_eq!(w.selected(), "system --stdio");
    w.write("config.toml", &format!("{trust}\nprefer_project_tsc=false"));
    assert_eq!(w.selected(), "system --lsp --stdio");
}

#[test]
fn missing_old_or_unrecognized_tsc_reports_the_required_version() {
    let w = Workspace::new();
    w.unavailable();
    for version in ["6.0.3", "unknown", "70broken"] {
        w.server("bin/tsc", "bad", version);
        w.unavailable();
    }
}

#[test]
fn explicit_command_takes_precedence_over_path_discovery() {
    let w = Workspace::new();
    w.server("bin/tsc", "system", "7.0.2");
    w.server("bin/custom", "custom", "");
    w.write("config.toml", "typescript=['custom','--stdio']");
    assert_eq!(w.selected(), "custom --stdio");
}

#[test]
fn blocked_version_probe_does_not_select_a_late_server() {
    let w = Workspace::new();
    w.write("bin/tsc", "#!/bin/sh\n/bin/sleep 3\necho 'Version 7.0.2'\n");
    fs::set_permissions(
        w.0.path().join("bin/tsc"),
        fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    w.unavailable();
}

#[test]
fn obsolete_server_setting_does_not_launch_the_old_binary() {
    let w = Workspace::new();
    w.write(
        "config.toml",
        "typescript=['typescript-language-server','--stdio']",
    );
    w.unavailable();
}

#[test]
fn references_keep_imports_and_uses_but_exclude_the_original_definition() {
    let w = Workspace::new();
    w.write("config.toml", "typescript=['python3','peer.py']");
    w.write("app.ts", "import {save} from './lib';\nsave();");
    w.write("lib.ts", "export function save(){}");
    w.write("peer.py",r#"import json,sys
from pathlib import Path
def site(file,line,col):
    p=dict(line=line,character=col)
    return dict(uri=Path(file).resolve().as_uri(),range=dict(start=p,end=p))
definition=site("lib.ts",0,16)
use=site("app.ts",1,0)
binding=site("app.ts",0,8)
stream=sys.stdin.buffer
while header:=stream.readline():
    n=int(header.split(b':')[1])
    assert stream.readline()==b'\r\n'
    req=json.loads(stream.read(n))
    if 'id' not in req: continue
    method=req['method']
    if method=='initialize': result={'capabilities':{'definitionProvider': True}}
    elif method=='textDocument/definition': result=[definition]
    elif method=='textDocument/references':
        result=[definition,binding,use,use] if req['params']['context']['includeDeclaration'] else [use]
    else: result=[]
    body=json.dumps(dict(jsonrpc='2.0',id=req['id'],result=result)).encode()
    sys.stdout.buffer.write(f'Content-Length: {len(body)}\r\n\r\n'.encode()+body)
    sys.stdout.buffer.flush()
"#);
    for target in ["lib.ts:1:17", "app.ts:2:1", "app.ts:1:9"] {
        let out = Command::new(env!("CARGO_BIN_EXE_codegraph"))
            .current_dir(w.0.path())
            .env("HOME", w.0.path())
            .env("TMPDIR", w.0.path())
            .args([
                "refs",
                target,
                "--config",
                "config.toml",
                "--json",
                "--no-index",
                "--idle",
                "0",
            ])
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        let result: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        let sites: Vec<_> = result["rows"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["site"].as_str().unwrap())
            .collect();
        assert_eq!(sites, ["app.ts:1:9", "app.ts:2:1"]);
    }
}

#[test]
fn system_tsc_works_without_a_writable_temp_directory() {
    let w = Workspace::new();
    w.server("bin/tsc", "system", "7.0.2");
    let root = w.0.path();
    let out = Command::new(env!("CARGO_BIN_EXE_codegraph"))
        .current_dir(root)
        .env("HOME", root)
        .env("PATH", root.join("bin"))
        .env("TMPDIR", root.join("app.ts"))
        .args([
            "def",
            "app.ts:1:10",
            "--config",
            "config.toml",
            "--no-index",
            "--idle",
            "0",
        ])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    assert_eq!(
        fs::read_to_string(root.join("selected")).unwrap().trim(),
        "system --lsp --stdio"
    );
}

#[test]
fn trusted_project_accepts_only_internal_package_links() {
    let w = Workspace::new();
    let root = w.0.path().canonicalize().unwrap();
    w.server("node_modules/.bin/tsc", "project", "7.1.0");
    w.write(
        "node_modules/.pnpm/ts/package.json",
        r#"{"version":"7.1.0"}"#,
    );
    w.write(
        "config.toml",
        &format!("trusted_projects=['{}']", root.display()),
    );
    let package = root.join("node_modules/typescript");
    std::os::unix::fs::symlink(".pnpm/ts", &package).unwrap();
    assert_eq!(w.selected(), "project --lsp --stdio");
    fs::remove_file(&package).unwrap();
    let outside = tempfile::tempdir().unwrap();
    fs::write(
        outside.path().join("package.json"),
        r#"{"version":"7.1.0"}"#,
    )
    .unwrap();
    std::os::unix::fs::symlink(outside.path(), package).unwrap();
    fs::remove_file(root.join("selected")).unwrap();
    w.unavailable();
}

#[test]
fn live_definition_uses_location_link_selection() {
    let w = Workspace::new();
    w.server("bin/tsc", "system", "7.0.2");
    let bin = w.0.path().join("bin/tsc");
    let script=fs::read_to_string(&bin).unwrap().replace("    msg=json",r#"    if req["method"]=="textDocument/definition":
        result=[dict(targetUri=req["params"]["textDocument"]["uri"],targetSelectionRange=dict(start=dict(line=0,character=0)))]
    msg=json"#);
    fs::write(bin, script).unwrap();
    let o = w.query();
    assert!(
        o.status.success() && String::from_utf8_lossy(&o.stdout).contains("app.ts:1:1"),
        "{o:?}"
    );
}
