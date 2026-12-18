//! Shared source discovery and read-only index access.
use anyhow::{Context, Result, ensure};
use std::{
    fs,
    path::{Path, PathBuf},
};
mod index;
pub mod source;
pub use index::Index;
pub fn language(file: &Path) -> Option<&'static str> {
    match file.extension()?.to_str()? {
        "rs" => Some("rust"),
        "py" | "pyi" => Some("python"),
        "js" | "jsx" | "mjs" | "cjs" | "ts" | "tsx" | "mts" | "cts" => Some("typescript"),
        "swift" => Some("swift"),
        _ => None,
    }
}
pub fn skip(name: &str) -> bool {
    name.starts_with('.')
        || matches!(
            name,
            "node_modules" | "target" | "build" | "dist" | "vendor" | "__pycache__"
        )
}
pub fn visit(dir: &Path, f: &mut impl FnMut(&Path) -> Result<()>) -> Result<()> {
    visit_with_apps(dir, f, &mut Default::default())
}

// App boundaries exist even before the first command or source is added.
pub fn visit_with_apps(
    dir: &Path,
    f: &mut impl FnMut(&Path) -> Result<()>,
    apps: &mut std::collections::BTreeSet<PathBuf>,
) -> Result<()> {
    let Some(entries) = source::optional(fs::read_dir(dir)) else {
        return Ok(());
    };
    for entry in entries {
        let Some(entry) = source::optional(entry) else {
            continue;
        };
        if skip(&entry.file_name().to_string_lossy()) {
            continue;
        }
        let Some(kind) = source::optional(entry.file_type()) else {
            continue;
        };
        if kind.is_dir() {
            if entry.file_name() == "src-tauri" {
                apps.insert(dir.to_owned());
            }
            visit_with_apps(&entry.path(), f, apps)?
        } else if kind.is_file() {
            f(&entry.path())?
        }
    }
    Ok(())
}
pub mod graph;
mod syntax;
pub use syntax::{RustTestScopes, evidence};
pub mod tauri;

pub fn is_test_file(path: &Path) -> bool {
    path.iter().any(|part| {
        let s = part.to_string_lossy();
        matches!(
            s.as_ref(),
            "test" | "tests" | "Tests" | "__tests__" | "tests.rs"
        ) || s.starts_with("test_")
            || s.contains(".test.")
            || s.contains(".spec.")
            || s.ends_with("Tests.swift")
    })
}
