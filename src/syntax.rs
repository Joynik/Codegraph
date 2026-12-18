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

// Inspect the attribute path rather than searching arbitrary arguments and doc strings.
pub(crate) fn rust_test_item(text: &str, item: Node) -> bool {
    if item.kind() == "mod_item" && field(text, item, "name") == Some("tests") {
        return true;
    }
    if !matches!(item.kind(), "mod_item" | "function_item" | "impl_item") {
        return false;
    }
    std::iter::successors(item.prev_named_sibling(), |n| n.prev_named_sibling())
        .take_while(|n| {
            matches!(
                n.kind(),
                "attribute_item" | "line_comment" | "block_comment"
            )
        })
        .filter(|n| n.kind() == "attribute_item")
        .filter_map(|n| n.named_child(0))
        .any(|attr| {
            let Some(path) = attr.named_child(0) else {
                return false;
            };
            match raw(text, path).rsplit("::").next() {
                Some("test") => true,
                Some("cfg") => attr.child_by_field_name("arguments").is_some_and(|args| {
                    raw(text, args)
                        .chars()
                        .filter(|c| !c.is_whitespace())
                        .eq("(test)".chars())
                }),
                _ => false,
            }
        })
}

#[derive(Default)]
pub struct RustTestScopes(Vec<std::ops::Range<tree_sitter::Point>>);
impl RustTestScopes {
    pub fn parse(text: &str) -> Result<Self> {
        let mut ranges = Self::default();
        if text.contains("test")
            && let Some(tree) = parse(Path::new("source.rs"), text)?
        {
            walk(tree.root_node(), |n| {
                if rust_test_item(text, n) {
                    ranges.0.push(n.start_position()..n.end_position());
                }
            });
        }
        Ok(ranges)
    }
    pub fn contains(&self, row: usize, byte_column: usize) -> bool {
        let point = tree_sitter::Point::new(row, byte_column);
        self.0.iter().any(|range| range.contains(&point))
    }
}

// Only the binding side introduces a name. Object keys, type annotations
// and default expressions may refer to completely different symbols.
pub(crate) fn js_binds(text: &str, n: Node, name: &str) -> bool {
    match n.kind() {
        "identifier" | "shorthand_property_identifier_pattern" => raw(text, n) == name,
        "pair_pattern" => n
            .child_by_field_name("value")
            .is_some_and(|v| js_binds(text, v, name)),
        "object_assignment_pattern" | "assignment_pattern" => n
            .child_by_field_name("left")
            .is_some_and(|v| js_binds(text, v, name)),
        "optional_parameter" | "required_parameter" => n
            .child_by_field_name("pattern")
            .is_some_and(|v| js_binds(text, v, name)),
        "rest_pattern" | "array_pattern" | "object_pattern" | "formal_parameters" => {
            let mut cursor = n.walk();
            n.named_children(&mut cursor)
                .any(|v| js_binds(text, v, name))
        }
        _ => false,
    }
}
