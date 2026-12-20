//! Shared declaration and type evidence. Each frontend appends its own relations.
use super::{Module, python, rust, typescript};
pub use codegraph_api::Relation;
use codegraph_syntax::{ancestors, coordinates, field, raw};
use tree_sitter::Node;
pub(super) fn record(m: &mut Module, text: &str, n: Node, frontend: &str) {
    let mut add = |kind: &str, symbol: &str, detail: &str, at: Node| {
        let (line, column) = coordinates(text, at);
        m.relations.push(Relation {
            kind: kind.into(),
            symbol: symbol.into(),
            detail: detail.into(),
            line,
            column,
        });
    };

    let imported = match frontend {
        "python" => python::observe::import(text, n),
        "typescript" => typescript::observe::import(text, n),
        _ => None,
    };
    if let Some((name, (src, original))) = imported {
        add("import", &name, &format!("{original} from {src}"), n);
    }
    let kind = match n.kind() {
        "struct_item" => "struct",
        "enum_item" | "enum_declaration" => "enum",
        "trait_item" => "trait",
        "interface_declaration" => "interface",
        "type_alias_declaration" | "type_item" => "type",
        "class_definition" | "class_declaration" => "class",
        "function_signature_item" | "method_signature" => "signature",
        _ => "",
    };
    if !kind.is_empty()
        && let Some(id) = n.child_by_field_name("name")
    {
        add(kind, raw(text, id), "", id);
    }
    match n.kind() {
        "type_identifier"
            if n.parent().is_some_and(|v| {
                matches!(
                    v.kind(),
                    "type_annotation"
                        | "field_declaration"
                        | "parameter"
                        | "reference_type"
                        | "type_arguments"
                        | "function_item"
                        | "type"
                        | "generic_type"
                        | "array_type"
                )
            }) =>
        {
            if let Some(owner) = ancestors(n)
                .find_map(|v| field(text, v, "name").or_else(|| field(text, v, "pattern")))
            {
                add("uses-type", owner, raw(text, n), n);
            }
        }
        _ => {}
    }

    match frontend {
        "python" => python::observe::relations(m, text, n),
        "typescript" => typescript::observe::relations(m, text, n),
        "rust" => rust::observe::relations(m, text, n),
        _ => {}
    }
}
