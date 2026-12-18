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
    fn selected(&self) -> String {
        let root = self.0.path();
        let out = Command::new(env!("CARGO_BIN_EXE_codegraph"))
            .current_dir(root)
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
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        fs::read_to_string(root.join("selected"))
            .unwrap()
            .trim()
            .into()
    }
}

#[test]
fn system_native_precedes_legacy_but_project_native_wins() {
    let w = Workspace::new();
    w.server("bin/tsc", "system", "7.0.2");
    assert_eq!(w.selected(), "system --lsp --stdio");
    w.server("node_modules/.bin/tsc", "project", "7.1.0");
    w.write(
        "node_modules/typescript/package.json",
        r#"{"version":"7.1.0"}"#,
    );
    assert_eq!(w.selected(), "project --lsp --stdio");
    w.write("config.toml", "prefer_project_tsc=false");
    assert_eq!(w.selected(), "legacy --stdio");
}

#[test]
fn missing_old_or_unrecognized_tsc_falls_back() {
    let w = Workspace::new();
    assert_eq!(w.selected(), "legacy --stdio");
    for version in ["6.0.3", "unknown", "70broken"] {
        w.server("bin/tsc", "bad", version);
        assert_eq!(w.selected(), "legacy --stdio");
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
    assert_eq!(w.selected(), "legacy --stdio");
}
