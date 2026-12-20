//! Shared tree traversal and source coordinates.
use std::collections::HashMap;
use tree_sitter::Node;
pub fn walk<'tree>(root: Node<'tree>, mut f: impl FnMut(Node<'tree>)) {
    walk_pruned(root, |node| {
        f(node);
        true
    })
}

/// Visit named nodes in source order. Return false to skip a node's descendants.
pub fn walk_pruned<'tree>(root: Node<'tree>, mut descend: impl FnMut(Node<'tree>) -> bool) {
    let mut cursor = root.walk();
    loop {
        let node = cursor.node();
        if (!node.is_named() || descend(node)) && cursor.goto_first_child() {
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

pub fn parameter_binds(text: &str, params: Node, name: &str) -> bool {
    let binding = params.child_by_field_name("pattern").unwrap_or(params);
    raw(text, binding)
        .split(|c: char| !c.is_alphanumeric() && c != '_' && c != '$')
        .any(|word| word == name)
}

// Keep candidate declarations per block. Whether a binding is visible still
// depends on the name and position of each individual call.
pub type BlockBindings<'tree> = HashMap<usize, Vec<Node<'tree>>>;
pub fn block_bindings<'a, 'tree>(
    a: Node<'tree>,
    bindings: &'a mut BlockBindings<'tree>,
    keep: impl Fn(Node) -> bool,
) -> &'a [Node<'tree>] {
    bindings.entry(a.id()).or_insert_with(|| {
        let mut cursor = a.walk();
        a.named_children(&mut cursor).filter(|s| keep(*s)).collect()
    })
}
pub fn coordinates(text: &str, n: Node) -> (usize, usize) {
    let point = n.start_position();
    (
        point.row + 1,
        1 + text[n.start_byte() - point.column..n.start_byte()]
            .chars()
            .count(),
    )
}

pub fn emit(
    relations: &mut Vec<codegraph_api::Relation>,
    kind: &str,
    symbol: &str,
    n: Node,
    text: &str,
    origin: (usize, usize),
) {
    let (line, col) = coordinates(text, n);
    relations.push(codegraph_api::Relation {
        kind: kind.into(),
        symbol: symbol.into(),
        detail: String::new(),
        line: line + origin.0,
        column: col + if line == 1 { origin.1 } else { 0 },
    });
}

pub mod bindings;

#[derive(Clone, Copy)]
pub struct Recovery {
    pub line: usize,
    pub column: usize,
    pub construct: &'static str,
}

impl Recovery {
    pub fn at(text: &str, offset: usize, construct: &'static str) -> Self {
        let prefix = &text[..offset];
        Self {
            line: prefix.bytes().filter(|b| *b == b'\n').count() + 1,
            column: prefix
                .rsplit('\n')
                .next()
                .unwrap_or_default()
                .chars()
                .count()
                + 1,
            construct,
        }
    }
}

// Include anonymous missing tokens. Stop at the outer error to avoid double counting.

/// Optional source hooks shared by discovery and parsing.
pub type Retry = fn(
    &str,
    &mut dyn FnMut(&[u8]) -> Option<tree_sitter::Tree>,
) -> Option<(tree_sitter::Tree, Recovery)>;
pub type Prepare = for<'a> fn(&std::path::Path, &'a str) -> std::borrow::Cow<'a, [u8]>;
pub trait EvidenceContext<'a> {
    fn enrich(&mut self, leaf: Node<'a>, text: &'a str, call: &mut String);
}
pub type EvidenceFactory = for<'a> fn(Node<'a>, &'a str) -> Box<dyn EvidenceContext<'a> + 'a>;
#[derive(Default)]
pub struct SourceRules {
    pub module: Option<fn(&std::path::Path) -> Option<&str>>,
    pub context: Option<EvidenceFactory>,
    pub test_item: Option<fn(&str, Node) -> bool>,
    pub incremental_function: Option<&'static str>,
    pub incremental_nodes: &'static [&'static str],
    pub definitions: &'static [&'static str],
    pub calls: &'static [&'static str],
    pub guards: &'static [&'static str],
    pub retry: Option<Retry>,
    pub prepare: Option<Prepare>,
    pub latin1: Option<fn(&[u8]) -> bool>,
}
