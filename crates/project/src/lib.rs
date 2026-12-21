//! Shared source discovery and read-only index access.
use anyhow::{Context, Result, ensure};
use std::{
    fs,
    path::{Path, PathBuf},
};

pub mod process;
pub mod source;
pub use codegraph_languages::language;

pub fn skip(name: &str) -> bool {
    name.starts_with('.') || discovery::generated(name)
}
pub fn visit(dir: &Path, f: &mut impl FnMut(&Path) -> Result<()>) -> Result<()> {
    visit_with_apps(dir, f, &mut Default::default())
}

pub mod discovery;
pub use codegraph_languages::is_test_file;
pub use discovery::{Exclusions, global_settings, visit_with_apps};
