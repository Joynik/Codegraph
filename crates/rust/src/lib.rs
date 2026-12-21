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

pub fn source_rules() -> codegraph_syntax::SourceRules {
    codegraph_syntax::SourceRules {
        module: Some(rust_file_module),
        context: Some(codegraph_rust_syntax::related::context),
        test_item: Some(codegraph_rust_syntax::rust_test_item),
        incremental_function: Some("function_item"),
        incremental_nodes: &[
            "parameters",
            "block",
            "expression_statement",
            "call_expression",
            "arguments",
            "let_declaration",
            "integer_literal",
            "boolean_literal",
            "unit_expression",
        ],
        definitions: &["function_item"],
        calls: &["call_expression", "macro_invocation"],
        guards: &["if_expression"],
        retry: Some(retry),
        ..Default::default()
    }
}
pub const PROVIDER: codegraph_api::Provider<tree_sitter::Language> = codegraph_api::Provider {
    name: "rust",
    version: env!("CARGO_PKG_VERSION"),
    extensions: &["rs"],
    query: || codegraph_api::QueryRules {
        hybrid: true,
        dispatch: Some("variant"),
        ambiguity: Some("Rust"),
        ..Default::default()
    },
    idle_seconds: 1800,
    native: true,
    adapter: Some("rust-analyzer"),
    legacy_receiver: |r| {
        matches!(r,codegraph_api::Receiver::Inferred(_,id) if id.name()=="Rust")
            || matches!(
                r,
                codegraph_api::Receiver::TraitMethod(..) | codegraph_api::Receiver::Typed(_)
            )
    },
    test_path: |s| s == "tests.rs",
    app_dirs: &["src-tauri"],
    compiler: Some("rustc"),
    interpreters: &[],
    build_manifest: Some("Cargo.toml"),
    configuration: |name| {
        matches!(
            name,
            "Cargo.toml" | "tauri.conf.json" | "tauri.conf.json5" | "Tauri.toml" | "rustfmt.toml"
        )
    },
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

use codegraph_syntax::Recovery;
use tree_sitter::Tree;
pub fn retry(text: &str, parse: &mut dyn FnMut(&[u8]) -> Option<Tree>) -> Option<(Tree, Recovery)> {
    rust::patterns(text, parse).or_else(|| {
        let offset = text.find("str![")?;
        let view = text.replace("str![", "mac![");
        let tree = parse(view.as_bytes())?;
        (!tree.root_node().has_error()).then(|| {
            (
                tree,
                Recovery::at(text, offset, "Rust primitive macro name"),
            )
        })
    })
}
mod rust {
    use super::*;
    use std::ops::Range;
    use tree_sitter::Node;

    // An ERROR may swallow a whole match, including later attributes. Probe the
    // possible spans first, then restore every span outside a field pattern.
    fn field(root: Node, range: &Range<usize>) -> bool {
        let Some(pattern) = root.descendant_for_byte_range(range.start, range.end) else {
            return false;
        };
        if pattern.kind() != "struct_pattern" || pattern.has_error() {
            return false;
        }
        let mut cursor = pattern.walk();
        pattern
            .children(&mut cursor)
            .find(|child| child.start_byte() >= range.end && !child.is_extra())
            .is_some_and(|next| next.kind() == "field_pattern")
    }

    fn mask(text: &str, ranges: &[Range<usize>]) -> Vec<u8> {
        let mut view = text.as_bytes().to_vec();
        for r in ranges {
            for b in &mut view[r.clone()] {
                if !matches!(*b, b'\r' | b'\n') {
                    *b = b' ';
                }
            }
        }
        view
    }

    pub(super) fn patterns(
        text: &str,
        parse: &mut dyn FnMut(&[u8]) -> Option<Tree>,
    ) -> Option<(Tree, Recovery)> {
        let mut spans = Vec::new();
        let mut end = 0;
        for (start, _) in text.match_indices("#[") {
            if start < end {
                continue;
            }
            let tail = &text[start..text.floor_char_boundary((start + 4096).min(text.len()))];
            let Some((attr, _)) = tail.split_once(']') else {
                continue;
            };
            let Some((name, _)) = attr[2..].split_once('(') else {
                continue;
            };
            if !matches!(
                name.trim(),
                "cfg" | "expect" | "allow" | "warn" | "deny" | "forbid"
            ) {
                continue;
            }
            let args = attr[2 + name.len()..].trim();
            if !args.starts_with('(') || !args.ends_with(')') {
                continue;
            }
            if spans.len() == 256 {
                return None;
            }
            end = start + attr.len() + 1;
            spans.push(start..end);
        }
        if spans.is_empty() {
            return None;
        }
        let mut candidate = parse(&mask(text, &spans))?;
        let count = spans.len();
        spans.retain(|r| field(candidate.root_node(), r));
        let first = spans.first()?.start;
        if count != spans.len() {
            drop(candidate);
            candidate = parse(&mask(text, &spans))?;
            if !spans.iter().all(|r| field(candidate.root_node(), r)) {
                return None;
            }
        }
        // Reject malformed token trees instead of making broken attributes disappear.
        let mut check = String::new();
        for span in &spans {
            check.push_str(&text[span.clone()]);
            check.push('\n');
        }
        check.push_str("struct Check;");
        let attrs = parse(check.as_bytes())?;
        let root = attrs.root_node();
        if root.has_error()
            || root.named_child_count() != spans.len() + 1
            || !(0..spans.len()).all(|i| {
                root.named_child(i as u32)
                    .is_some_and(|n| n.kind() == "attribute_item")
            })
        {
            return None;
        }
        Some((
            candidate,
            Recovery::at(
                text,
                first,
                if text[first..].starts_with("#[cfg(") {
                    "Rust #[cfg] on a pattern field"
                } else {
                    "Rust attribute on a pattern field"
                },
            ),
        ))
    }
}

/// File-based Rust module qualifier for free functions.
pub fn rust_file_module(path: &std::path::Path) -> Option<&str> {
    if path.extension()? != "rs" {
        return None;
    }
    match path.file_stem()?.to_str()? {
        "mod" => path.parent()?.file_name()?.to_str(),
        "main" | "lib" => None,
        stem => Some(stem),
    }
}
