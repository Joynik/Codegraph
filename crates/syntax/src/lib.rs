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

// Only the binding side introduces a name. Object keys, type annotations
// and default expressions may refer to completely different symbols.
pub fn loop_binding(text: &str, n: Node, name: &str) -> bool {
    n.kind() == "for_in_statement"
        && n.child_by_field_name("left")
            .is_some_and(|pattern| js_binds(text, pattern, name))
}
pub fn js_binds(text: &str, n: Node, name: &str) -> bool {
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
        "import_specifier" => {
            field(text, n, "alias").or_else(|| field(text, n, "name")) == Some(name)
        }
        "import_statement" | "import_clause" | "namespace_import" | "named_imports"
        | "rest_pattern" | "array_pattern" | "object_pattern" | "formal_parameters" => {
            let mut cursor = n.walk();
            n.named_children(&mut cursor)
                .any(|v| js_binds(text, v, name))
        }
        _ => false,
    }
}

// A type annotation such as Props<typeof Button> does not bind Button.
pub fn parameter_binds(text: &str, params: Node, name: &str) -> bool {
    if matches!(
        params.kind(),
        "formal_parameters" | "object_pattern" | "array_pattern"
    ) {
        return js_binds(text, params, name);
    }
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
) -> &'a [Node<'tree>] {
    bindings.entry(a.id()).or_insert_with(|| {
        let mut cursor = a.walk();
        a.named_children(&mut cursor)
            .filter(|s| match s.kind() {
                "expression_statement" => {
                    s.named_child(0).is_some_and(|v| v.kind() == "assignment")
                }
                "let_declaration" | "lexical_declaration" | "variable_declaration" => true,
                _ => false,
            })
            .collect()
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
