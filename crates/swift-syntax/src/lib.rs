use codegraph_syntax::{ancestors, field, raw};
use tree_sitter::Node;
pub mod trivia;
pub fn owner(text: &str, n: Node) -> String {
    let mut parts: Vec<_> = ancestors(n)
        .filter(|a| a.kind() == "class_declaration")
        .filter_map(|a| field(text, a, "name"))
        .collect();
    parts.reverse();
    parts.join(".")
}

pub fn property(n: Node) -> Option<Node> {
    n.child_by_field_name("name")?
        .child_by_field_name("bound_identifier")
}

pub fn constructor(text: &str, call: Node) -> Option<String> {
    let id = call.named_child(0)?;
    (id.kind() == "simple_identifier" && raw(text, id).starts_with(char::is_uppercase))
        .then(|| raw(text, id).to_owned())
}

pub fn named_type(text: &str, n: Node) -> Option<String> {
    let mut cursor = n.walk();
    let ty = n
        .named_children(&mut cursor)
        .find(|c| matches!(c.kind(), "type_annotation" | "user_type"))?;
    let ty = if ty.kind() == "type_annotation" {
        ty.child_by_field_name("name")?
    } else {
        ty
    };
    (ty.kind() == "user_type").then(|| raw(text, ty).to_owned())
}
