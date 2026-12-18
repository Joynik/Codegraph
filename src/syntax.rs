//! A single syntax tree per changed file feeds both language and bridge extractors.
use crate::language;
use anyhow::{Context, Result};
use std::path::Path;
use tree_sitter::{Node, Parser, Tree};

pub fn parse(path: &Path, text: &str) -> Result<Option<Tree>> {
    let grammar = match language(path) {
        Some("rust") => tree_sitter_rust::LANGUAGE,
        Some("python") => tree_sitter_python::LANGUAGE,
        Some("typescript") if path.extension().is_some_and(|x| x == "tsx" || x == "jsx") => {
            tree_sitter_typescript::LANGUAGE_TSX
        }
        Some("typescript") => tree_sitter_typescript::LANGUAGE_TYPESCRIPT,
        _ => return Ok(None),
    };
    let mut parser = Parser::new();
    parser.set_language(&grammar.into())?;
    Ok(Some(
        parser
            .parse(text, None)
            .context("source parse interrupted")?,
    ))
}
pub fn walk(root: Node, mut f: impl FnMut(Node)) {
    let mut cursor = root.walk();
    loop {
        if cursor.node().is_named() {
            f(cursor.node())
        }
        if cursor.goto_first_child() {
            continue;
        }
        while !cursor.goto_next_sibling() {
            if !cursor.goto_parent() {
                return;
            }
        }
    }
}
pub fn raw<'a>(text: &'a str, n: Node) -> &'a str {
    &text[n.byte_range()]
}
pub fn field<'a>(text: &'a str, n: Node, key: &str) -> Option<&'a str> {
    n.child_by_field_name(key).map(|v| raw(text, v))
}
pub fn ancestors(n: Node<'_>) -> impl Iterator<Item = Node<'_>> {
    std::iter::successors(n.parent(), |v| v.parent())
}
