use codegraph_api::Relation;
use codegraph_syntax::{emit, raw};
use tree_sitter::Node;
pub fn observe(relations: &mut Vec<Relation>, text: &str, n: Node, origin: (usize, usize)) {
    let s = raw(text, n);
    match n.kind() {
        "at_rule" if s.starts_with("@custom-variant") => {
            if let Some(name) = s.split_whitespace().nth(1) {
                emit(
                    relations,
                    "css-variant",
                    name.trim_end_matches(';'),
                    n,
                    text,
                    origin,
                );
            }
        }
        "class_name" if text.as_bytes().get(n.start_byte().saturating_sub(1)) == Some(&b'.') => {
            emit(relations, "selector", &format!(".{s}"), n, text, origin)
        }
        "id_name" => emit(relations, "selector", &format!("#{s}"), n, text, origin),
        "property_name" if s.starts_with("--") => {
            emit(relations, "custom-property", s, n, text, origin)
        }
        "plain_value"
            if s.starts_with("--")
                && codegraph_syntax::ancestors(n)
                    .any(|a| a.kind() == "call_expression" && raw(text, a).starts_with("var(")) =>
        {
            emit(relations, "property-use", s, n, text, origin)
        }
        "import_statement" => {
            if let Some(v) = n.named_child(0) {
                let s = raw(text, v).trim();
                let s = s
                    .strip_prefix("url(")
                    .and_then(|v| v.strip_suffix(')'))
                    .unwrap_or(s)
                    .trim()
                    .trim_matches(['\'', '"']);
                emit(relations, "css-import", s, v, text, origin)
            }
        }
        _ => {}
    }
}
