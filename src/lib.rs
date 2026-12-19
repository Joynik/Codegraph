//! Shared source discovery and read-only index access.
use anyhow::{Context, Result, ensure};
use std::{
    fs,
    path::{Path, PathBuf},
};
mod index;
pub mod source;
pub use index::{Generation, Index};
pub fn language(file: &Path) -> Option<&'static str> {
    match file.extension()?.to_str()? {
        "rs" => Some("rust"),
        "py" | "pyi" => Some("python"),
        "js" | "jsx" | "mjs" | "cjs" | "ts" | "tsx" | "mts" | "cts" => Some("typescript"),
        "swift" => Some("swift"),
        "dart" => Some("dart"),
        "html" | "htm" | "vue" | "svelte" => Some("html"),
        "css" => Some("css"),
        _ => None,
    }
}
pub fn skip(name: &str) -> bool {
    name.starts_with('.') || discovery::generated(name)
}
pub fn visit(dir: &Path, f: &mut impl FnMut(&Path) -> Result<()>) -> Result<()> {
    visit_with_apps(dir, f, &mut Default::default())
}

mod discovery;
pub use discovery::{Exclusions, global_settings, visit_with_apps};
pub mod graph;
mod syntax;
pub use syntax::{RustTestScopes, evidence, parse as parse_source};
pub mod bridges;
pub use bridges as tauri;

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
            || s.ends_with("_test.dart")
    })
}
