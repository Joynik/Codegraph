pub mod buffers;
pub mod changes;
use anyhow::{Context, Result, ensure};
use codegraph_state as settings;
use serde_json::Value;
use std::{
    fs,
    os::unix::fs::symlink,
    path::{Path, PathBuf},
};
use url::Url;

const MANIFEST: &str = r#"// swift-tools-version: 5.9
import PackageDescription
let package = Package(name: "Codegraph", targets: [
    .executableTarget(name: "App", path: "Sources")
])
"#;

#[derive(serde::Deserialize, Hash, PartialEq)]
#[serde(rename_all = "lowercase")]
enum ModuleCache {
    Shared,
    Project,
}

#[derive(serde::Deserialize, Hash)]
#[serde(default, deny_unknown_fields)]
pub struct Settings {
    pub command: Vec<String>,
    module_cache: ModuleCache,
    module_cache_dir: Option<PathBuf>,
    optimize_modules: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            command: vec!["sourcekit-lsp".into()],
            module_cache: ModuleCache::Shared,
            module_cache_dir: None,
            optimize_modules: true,
        }
    }
}

pub fn validate(value: &toml::Value) -> Result<()> {
    let config: Settings = value.clone().try_into()
        .context("invalid [swift] settings: check command, module_cache (shared or project), module_cache_dir and optimize_modules")?;
    ensure!(
        config.command.first().is_some_and(|s| !s.trim().is_empty()),
        "swift.command expects an array starting with an executable name"
    );
    if let Some(path) = config.module_cache_dir {
        ensure!(
            (path.is_absolute() || path.starts_with("~"))
                && path.components().count() > 1
                && !path
                    .components()
                    .any(|c| c == std::path::Component::ParentDir)
                && !path.as_os_str().as_encoded_bytes().contains(&0),
            "swift.module_cache_dir expects an absolute path or ~/directory without '..'"
        );
    }
    Ok(())
}

impl Settings {
    // Include the effective flags in the session key so config changes start a new server.
    pub fn server_args(
        &self,
        root: &Path,
        prepare: bool,
        log: fn(&'static str, &anyhow::Error),
    ) -> Result<Vec<String>> {
        let mut cmd = self.command.clone();
        if cmd != ["sourcekit-lsp"]
            || std::env::var_os("SWIFTPM_MODULECACHE_OVERRIDE").is_some()
            || !generated(root)?
        {
            return Ok(cmd);
        }
        if self.module_cache == ModuleCache::Shared {
            match module_cache(self.module_cache_dir.as_deref(), prepare) {
                Ok(path) => {
                    cmd.extend(["-Xswiftc", "-module-cache-path", "-Xswiftc"].map(String::from));
                    cmd.push(
                        path.into_os_string()
                            .into_string()
                            .map_err(|_| anyhow::anyhow!("invalid Swift cache path"))?,
                    );
                }
                Err(e) => {
                    if prepare {
                        log("swift_module_cache", &e);
                    }
                    if self.module_cache_dir.is_some() {
                        return Err(e.context("cannot use swift.module_cache_dir"));
                    }
                    return Ok(cmd);
                }
            }
        }
        if self.optimize_modules {
            // Match SourceKit-LSP's detailed indexing format during SwiftPM preparation.
            for flag in [
                "-fretain-comments-from-system-headers",
                "-Xclang",
                "-detailed-preprocessing-record",
                "-Xclang",
                "-fmodule-format=raw",
            ] {
                cmd.extend(["-Xswiftc", "-Xcc", "-Xswiftc", flag].map(String::from));
            }
        }
        Ok(cmd)
    }
}

fn module_cache(custom: Option<&Path>, prepare: bool) -> Result<PathBuf> {
    let home = || {
        std::env::var_os("HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .context("missing home directory")
    };
    let cache = match custom {
        Some(path) => match path.strip_prefix("~") {
            Ok(relative) => home()?.join(relative),
            Err(_) => path.to_owned(),
        },
        None => {
            let base = home()?.join(if cfg!(target_os = "macos") {
                "Library/Caches"
            } else {
                ".cache"
            });
            let dir = base.join("codegraph");
            if prepare {
                fs::create_dir_all(base)?;
                settings::private_dir(&dir)?;
            }
            dir.join("swift-modules")
        }
    };
    if prepare {
        if custom.is_some() {
            fs::create_dir_all(cache.parent().context("missing cache parent")?)?;
        }
        settings::private_dir(&cache)?;
        tempfile::tempfile_in(&cache)?;
    }
    Ok(cache)
}

pub fn generated(root: &Path) -> Result<bool> {
    let sources = root.join("Sources");
    Ok(!root.join("Package.swift").try_exists()?
        && !root.join("buildServer.json").try_exists()?
        && root.join("project.yml").is_file()
        && sources.is_dir()
        && !sources.is_symlink())
}

// Creating .codegraph switches the cache from temporary to project-local.
// Select that location before any language writes its first snapshot.
pub fn prepare_state(base: &Path, roots: &[(PathBuf, String)]) -> Result<()> {
    for (root, lang) in roots {
        if lang == "swift" && root.starts_with(base) && generated(root)? {
            settings::state(base)?;
            break;
        }
    }
    Ok(())
}

fn identifier(s: &str) -> bool {
    s.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && s.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
}

use codegraph_swift_project::xcodegen as targets;

// SwiftPM can otherwise pick different deployment targets for the app
// and XCTest, producing separate Clang module caches for the same SDK.
fn deployment_target(text: &str) -> Option<String> {
    let options = text
        .lines()
        .skip_while(|l| l.trim_end() != "options:")
        .skip(1)
        .filter(|l| !l.trim().is_empty() && !l.trim_start().starts_with('#'))
        .take_while(|l| l.starts_with(' '));
    let version = options
        .skip_while(|l| l.trim_end() != "  deploymentTarget:")
        .skip(1)
        .take_while(|l| l.starts_with("    "))
        .find_map(|l| l.strip_prefix("    macOS:"))?
        .split('#')
        .next()?
        .trim()
        .trim_matches(['"', '\'']);
    let mut parts = version.split('.');
    ((2..=3).contains(&parts.clone().count())
        && parts.all(|part| !part.is_empty() && part.bytes().all(|c| c.is_ascii_digit())))
    .then(|| version.to_owned())
}

#[derive(Default)]
pub struct Layout {
    app: String,
    macos: Option<String>,
    tests: Vec<(String, String)>,
}

impl Layout {
    pub fn read(root: &Path) -> Result<Self> {
        let project = root.join("project.yml");
        if project.is_symlink() || project.metadata()?.len() > 1024 * 1024 {
            return Ok(Self::default());
        }
        let text = fs::read_to_string(project)?;
        let targets = targets(&text);
        let mut apps = targets.iter().filter(|t| t.kind == "application");
        let Some(app) = apps.next() else {
            return Ok(Self::default());
        };
        let module = if app.module.is_empty() {
            app.name
        } else {
            app.module
        };
        if apps.next().is_some() || !identifier(module) || root.join("Tests").is_symlink() {
            return Ok(Self::default());
        }
        let mut tests = Vec::new();
        for t in &targets {
            if !matches!(t.kind, "bundle.unit-test" | "bundle.ui-testing")
                || !identifier(t.name)
                || t.name == module
            {
                continue;
            }
            for path in &t.paths {
                let Some(dir) = path.strip_prefix("Tests/") else {
                    continue;
                };
                if !identifier(dir) || !root.join(path).is_dir() || root.join(path).is_symlink() {
                    continue;
                }
                if !tests
                    .iter()
                    .any(|(name, p): &(String, String)| name == t.name || p == path)
                {
                    tests.push((t.name.to_owned(), path.to_string()));
                }
                break;
            }
        }
        Ok(Self {
            app: module.into(),
            macos: deployment_target(&text),
            tests,
        })
    }
    pub fn includes(&self, path: &Path) -> bool {
        path.starts_with("Sources") || self.tests.iter().any(|(_, p)| path.starts_with(p))
    }
    fn manifest(&self) -> String {
        if self.tests.is_empty() {
            return MANIFEST.into();
        }
        let mut targets = format!(
            r#".executableTarget(name: "{}", path: "Sources")"#,
            self.app
        );
        for (name, path) in &self.tests {
            targets.push_str(&format!(
                ",\n    .testTarget(name: \"{name}\", dependencies: [\"{}\"], path: \"{path}\")",
                self.app
            ));
        }
        let platform = self
            .macos
            .as_ref()
            .map(|v| format!("platforms: [.macOS(\"{v}\")], "))
            .unwrap_or_default();
        format!(
            "// swift-tools-version: 5.9\nimport PackageDescription\nlet package = Package(name: \"Codegraph\", {platform}targets: [\n    {targets}\n])\n"
        )
    }
}

pub struct Package {
    pub dir: PathBuf,
    original: String,
    linked: String,
}

impl Package {
    pub fn prepare(base: &Path, root: &Path) -> Result<Option<Self>> {
        if !generated(root)? {
            return Ok(None);
        }
        let base = if root.starts_with(base) { base } else { root };
        let cache = settings::state(base)?.join("swift");
        settings::private_dir(&cache)?;
        let relative = root.strip_prefix(base)?;
        let key = xxhash_rust::xxh3::xxh3_64(relative.as_os_str().as_encoded_bytes());
        let dir = cache.join(format!("{key:016x}"));
        settings::private_dir(&dir)?;
        let layout = Layout::read(root)?;
        let mut linked = vec!["Sources"];
        if !layout.tests.is_empty() {
            linked.push("Tests");
        }
        for folder in linked {
            let link = dir.join(folder);
            let target = Path::new("../../..").join(relative).join(folder);
            if let Err(e) = symlink(&target, &link)
                && e.kind() != std::io::ErrorKind::AlreadyExists
            {
                return Err(e.into());
            }
            ensure!(
                fs::read_link(&link)? == target,
                "unexpected Swift source link"
            );
        }
        let manifest = dir.join("Package.swift");
        let content = layout.manifest();
        let stamp = |s: &str| {
            format!(
                "// Codegraph {:016x}",
                xxhash_rust::xxh3::xxh3_64(s.as_bytes())
            )
        };
        let expected = if content == MANIFEST {
            content
        } else {
            format!("{content}{}", stamp(&content))
        };
        settings::create(&manifest, &expected)?;
        let current = fs::read_to_string(&manifest)?;
        if current != expected {
            ensure!(
                current == MANIFEST
                    || current
                        .rsplit_once("// Codegraph ")
                        .is_some_and(|(body, _)| current == format!("{body}{}", stamp(body))),
                "unexpected Swift manifest"
            );
            let tmp = tempfile::NamedTempFile::new_in(&dir)?;
            fs::write(tmp.path(), expected)?;
            tmp.persist(&manifest)?;
        }
        let directory_uri = |p: &Path| {
            Url::from_directory_path(p)
                .map(String::from)
                .map_err(|_| anyhow::anyhow!("invalid Swift directory"))
        };
        Ok(Some(Self {
            original: directory_uri(root)?,
            linked: directory_uri(&dir)?,
            dir,
        }))
    }

    pub fn outgoing(&self, message: &mut Value) {
        translate(message, &self.original, &self.linked);
    }
    pub fn incoming(&self, message: &mut Value) {
        translate(message, &self.linked, &self.original);
    }
}

// Keep source text and opaque call hierarchy data unchanged.
fn translate(value: &mut Value, from: &str, to: &str) {
    match value {
        Value::Array(items) => {
            for item in items {
                translate(item, from, to);
            }
        }
        Value::Object(fields) => {
            for (key, item) in fields {
                if matches!(key.as_str(), "uri" | "targetUri") {
                    if let Some(path) = item.as_str().and_then(|s| s.strip_prefix(from))
                        && (path.starts_with("Sources/") || path.starts_with("Tests/"))
                    {
                        *item = Value::String(format!("{to}{path}"));
                    }
                } else if key != "data" {
                    translate(item, from, to);
                }
            }
        }
        _ => {}
    }
}

impl codegraph_lsp::Mapping for Package {
    fn root(&self) -> &Path {
        &self.dir
    }
    fn outgoing(&self, message: &mut Value) {
        self.outgoing(message)
    }
    fn incoming(&self, message: &mut Value) {
        self.incoming(message)
    }
}

pub fn policy() -> codegraph_server_policy::Policy {
    codegraph_server_policy::Policy {
        synchronize: Some(sync_swift_index),
        rebase: true,
        session_env: &["HOME", "SWIFTPM_MODULECACHE_OVERRIDE"],
        ..Default::default()
    }
}

use codegraph_lsp::RpcError;
pub fn sync_swift_index(server: &mut codegraph_server_policy::Request<'_>) -> Result<()> {
    // Older servers can still return partial results without this extension.
    match server("workspace/synchronize", serde_json::json!({"index": true})) {
        Ok(_) => Ok(()),
        Err(e) if matches!(e.downcast_ref::<RpcError>(), Some(RpcError(Some(-32601)))) => Ok(()),
        Err(e) => Err(e),
    }
}

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn generated_package_upgrades_in_place_and_round_trips_test_locations() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path();
        let root = base.join("Example App");
        fs::create_dir_all(root.join("Sources")).unwrap();
        let spec = root.join("project.yml");
        fs::write(&spec, "name: Demo").unwrap();
        let prepare = || Package::prepare(base, &root).unwrap().unwrap();
        let original = prepare();
        let manifest = original.dir.join("Package.swift");
        assert_eq!(fs::read_to_string(&manifest).unwrap(), MANIFEST);

        fs::create_dir_all(root.join("Tests/Unit")).unwrap();
        fs::write(&spec, "targets:\n  Demo:\n    type: application\n  DemoTests:\n    type: bundle.unit-test\n    sources:\n      - Tests/Unit\n").unwrap();
        let package = prepare();
        assert_eq!(original.dir, package.dir);
        assert!(
            fs::read_to_string(&manifest)
                .unwrap()
                .contains(".testTarget(")
        );
        let path = "Tests/Unit/File.swift";
        let uri = Url::from_file_path(root.join(path)).unwrap().to_string();
        let linked = Url::from_file_path(package.dir.join(path))
            .unwrap()
            .to_string();
        let before = json!({"textDocument":{"uri":uri}, "data":{"uri":uri}});
        let mut request = before.clone();
        package.outgoing(&mut request);
        assert_eq!(request["textDocument"]["uri"], linked);
        assert_eq!(request["data"]["uri"], uri);
        package.incoming(&mut request);
        assert_eq!(request, before);

        fs::write(&spec, "name: Demo").unwrap();
        prepare();
        assert_eq!(fs::read_to_string(&manifest).unwrap(), MANIFEST);
    }
}

pub mod snapshot;

/// An incremental session needs explicit confirmation before reusing coordinates.
pub fn confirm_edits(server: &mut codegraph_lsp::Server) -> Result<()> {
    server.call("workspace/synchronize", serde_json::json!({"index":true}))?;
    Ok(())
}
pub fn changed(server: &mut codegraph_lsp::Server, uri: &str) -> Result<()> {
    server.notify(
        "textDocument/didSave",
        serde_json::json!({"textDocument":{"uri":uri}}),
    )?;
    server.notify(
        "workspace/didChangeWatchedFiles",
        serde_json::json!({"changes":[{"uri":uri,"type":2}]}),
    )?;
    Ok(())
}
