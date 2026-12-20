//! Dispatch project files to the readers selected by this build.
use codegraph_bridge_build as compilation;
pub use codegraph_core::graph::config::ConfigFile;
#[cfg(feature = "rust")]
use codegraph_rust_project::Manifest;
#[cfg(feature = "typescript")]
pub use codegraph_typescript_project::{Inherited, Mapping, ReadConfig, is_ts};
use std::path::Path;
pub fn build_script(path: &Path) -> bool {
    matches!(
        path.file_name().and_then(|s| s.to_str()),
        Some("Makefile" | "build.sh" | "build.bash" | "build.zsh")
    )
}
pub fn supported(path: &Path) -> bool {
    let name = path.file_name().and_then(|p| p.to_str()).unwrap_or("");
    build_script(path)
        || matches!(
            name,
            "project.yml"
                | "pubspec.yaml"
                | "project.pbxproj"
                | "Cargo.toml"
                | "pyproject.toml"
                | "ty.toml"
                | "uv.lock"
                | "poetry.lock"
                | "pdm.lock"
                | "Pipfile.lock"
                | "Pipfile"
                | "requirements-dev.txt"
                | "constraints.txt"
                | "package.json"
                | "tsconfig.json"
                | "jsconfig.json"
                | "components.json"
                | "knip.json"
                | "tauri.conf.json"
                | "mise.toml"
                | "bunfig.toml"
                | "rustfmt.toml"
                | "ruff.toml"
                | "setup.cfg"
                | "requirements.txt"
                | "Dockerfile"
                | "compose.yaml"
                | "compose.yml"
        )
        || name.ends_with(".config.json")
        || name.ends_with(".config.toml")
        || name.starts_with("tsconfig.") && name.ends_with(".json")
        || path.starts_with(".github/workflows")
            && (name.ends_with(".yml") || name.ends_with(".yaml"))
}
fn read(path: &Path) -> Option<ConfigFile> {
    if build_script(path) {
        let text = crate::source::read(path.parent()?, path).ok()?;
        return Some(ConfigFile {
            commands: compilation::script(&text),
            ..ConfigFile::default()
        });
    }
    #[cfg(feature = "dart")]
    if path.ends_with("pubspec.yaml") {
        return codegraph_dart_project::read(path);
    }
    #[cfg(feature = "swift")]
    if path.ends_with("project.yml") || path.ends_with("project.pbxproj") {
        let text = crate::source::read(path.parent()?, path).ok()?;
        return Some(ConfigFile {
            targets: codegraph_swift_project::read(path, &text),
            ..ConfigFile::default()
        });
    }
    #[cfg(feature = "rust")]
    if path.ends_with("Cargo.toml") {
        return Some(ConfigFile {
            package: codegraph_rust_project::Package::read(path),
            ..ConfigFile::default()
        });
    }

    #[cfg(feature = "typescript")]
    if is_ts(path) {
        return ConfigFile::read(path);
    }
    None
}
pub fn load(root: &Path, file: &Path) -> ConfigFile {
    read(&root.join(file)).unwrap_or_default()
}
