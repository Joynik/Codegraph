use codegraph_api::single;
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};
pub use tree_sitter_rust::LANGUAGE;
fn crate_dir(file: &Path) -> Option<&Path> {
    file.ancestors().find(|p| p.ends_with("src"))
}

pub fn rust_module(file: &Path, source: &str, paths: &HashMap<PathBuf, usize>) -> Option<usize> {
    let root = crate_dir(file)?;
    let mut path = if matches!(file.file_name()?.to_str()?, "lib.rs" | "main.rs" | "mod.rs") {
        file.parent()?.to_owned()
    } else {
        file.with_extension("")
    };
    let mut parts = source.split("::").peekable();
    match *parts.peek()? {
        "crate" => {
            parts.next();
            path = root.to_owned();
        }
        "self" => {
            parts.next();
        }
        "super" => {
            while parts.peek() == Some(&"super") {
                parts.next();
                if path == root || !path.pop() {
                    return None;
                }
            }
        }
        _ => return None,
    }
    if path == root && parts.peek().is_none() {
        return single(
            ["lib.rs", "main.rs"]
                .into_iter()
                .filter_map(|f| paths.get(&root.join(f)).copied()),
        );
    }
    for segment in parts {
        if segment.is_empty() || !segment.chars().all(|c| c.is_alphanumeric() || c == '_') {
            return None;
        }
        path.push(segment)
    }
    single(
        [path.with_extension("rs"), path.join("mod.rs")]
            .into_iter()
            .filter_map(|p| paths.get(&p).copied()),
    )
}

pub const PROVIDER: codegraph_api::Provider<tree_sitter::Language> = codegraph_api::Provider {
    name: "rust",
    version: env!("CARGO_PKG_VERSION"),
    extensions: &["rs"],
    markers: &["Cargo.toml"],
    dependencies: &[
        "Cargo.lock",
        "rust-toolchain",
        "rust-toolchain.toml",
        ".cargo/config.toml",
        ".cargo/config",
    ],
    grammar: |_| LANGUAGE.into(),
};
