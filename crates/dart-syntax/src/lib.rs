use codegraph_api::Receiver;
use codegraph_syntax::{field, raw};
use tree_sitter::Node;
pub fn children(n: Node) -> impl Iterator<Item = Node> {
    (0..n.named_child_count()).filter_map(move |i| n.named_child(i as _))
}
pub fn is_type(n: Node) -> bool {
    matches!(
        n.kind(),
        "class_declaration" | "enum_declaration" | "extension_declaration" | "mixin_declaration"
    )
}
pub fn signature(n: Node) -> bool {
    matches!(
        n.kind(),
        "function_signature"
            | "constructor_signature"
            | "constant_constructor_signature"
            | "factory_constructor_signature"
            | "getter_signature"
            | "setter_signature"
    )
}
pub fn target<'a>(text: &str, n: Node<'a>) -> Option<(Node<'a>, Receiver, bool)> {
    let callback = n.kind() == "named_argument";
    let expr = match n.kind() {
        "call_expression" => n.child_by_field_name("function")?,
        "const_object_expression" | "new_expression" => {
            let ty = n.child_by_field_name("type")?;
            let mut ids = children(ty).filter(|c| c.kind() == "type_identifier");
            let id = ids.next()?;
            return Some(if let Some(method) = ids.next() {
                (method, Receiver::Named(raw(text, id).into()), false)
            } else {
                (id, Receiver::Local, false)
            });
        }
        "named_argument"
            if field(text, n, "name")
                .or_else(|| n.named_child(0).map(|v| raw(text, v)))
                .is_some_and(|v| {
                    v.starts_with("on") || v.starts_with("builder") || v.starts_with("itemBuilder")
                }) =>
        {
            n.named_child(1)?
        }
        _ => return None,
    };
    if expr.kind() == "identifier" {
        return Some((expr, Receiver::Local, callback));
    }
    let id = expr.child_by_field_name("property")?;
    // Never copy the source of a receiver chain into the persistent index.
    let receiver = match expr.child_by_field_name("object") {
        Some(obj) if obj.kind() == "identifier" => Receiver::Named(raw(text, obj).into()),
        Some(obj) if raw(text, obj) == "this" => Receiver::This,
        Some(obj) if raw(text, obj) == "super" => Receiver::Super,
        _ => Receiver::Unknown,
    };
    Some((id, receiver, callback))
}
