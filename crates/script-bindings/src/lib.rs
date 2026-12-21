use codegraph_syntax::{field, raw};
use tree_sitter::Node;
// Only the binding side introduces a name. Object keys, type annotations
// and default expressions may refer to completely different symbols.
pub fn loop_binding(text: &str, n: Node, name: &str) -> bool {
    if n.kind() == "for_statement"
        && let Some(init) = n.child_by_field_name("initializer")
        && matches!(init.kind(), "lexical_declaration" | "variable_declaration")
    {
        let mut cursor = init.walk();
        return init.named_children(&mut cursor).any(|v| {
            v.child_by_field_name("name")
                .is_some_and(|p| js_binds(text, p, name))
        });
    }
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
    codegraph_syntax::parameter_binds(text, params, name)
}
