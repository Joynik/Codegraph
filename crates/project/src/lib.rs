//! Shared source discovery and read-only index access.
use anyhow::{Context, Result, ensure};
use std::{
    fs,
    path::{Path, PathBuf},
};

pub mod source;
pub use codegraph_languages::language;

pub fn skip(name: &str) -> bool {
    name.starts_with('.') || discovery::generated(name)
}
pub fn visit(dir: &Path, f: &mut impl FnMut(&Path) -> Result<()>) -> Result<()> {
    visit_with_apps(dir, f, &mut Default::default())
}

pub mod discovery;
pub use discovery::{Exclusions, global_settings, visit_with_apps};
pub mod cargo;
pub mod config;
pub mod targets;
use codegraph_api::single;
use codegraph_bridge_build as compilation;
use codegraph_core::graph::{Graph, import_path};
use codegraph_parser as syntax;
use std::collections::{BTreeMap, HashMap};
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
