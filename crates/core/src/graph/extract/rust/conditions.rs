use super::*;
use crate::graph::conditions::Condition;

fn group(text: &str, node: Node, op: &str, depth: u8) -> Condition {
    if depth == 0 || node.end_byte() - node.start_byte() > 4096 {
        return Condition::Unknown;
    }
    let mut cursor = node.walk();
    let tokens: Vec<_> = node
        .children(&mut cursor)
        .filter(|n| !n.is_extra() && !matches!(n.kind(), "(" | ")"))
        .collect();
    let mut parts: Vec<_> = tokens
        .split(|n| n.kind() == ",")
        .filter(|p| !p.is_empty())
        .map(|part| match part {
            [key, eq, value] if eq.kind() == "=" && value.kind() == "string_literal" => {
                Condition::Flag(
                    raw(text, *key).into(),
                    raw(text, *value).trim_matches('"').into(),
                )
            }
            [key, args] if args.kind() == "token_tree" => {
                group(text, *args, raw(text, *key), depth - 1)
            }
            [key] => Condition::Flag(raw(text, *key).into(), String::new()),
            _ => Condition::Unknown,
        })
        .collect();
    match op {
        "cfg" if parts.len() == 1 => parts.remove(0),
        "not" if parts.len() == 1 => Condition::Not(Box::new(parts.remove(0))),
        "all" => Condition::All(parts),
        "any" => Condition::Any(parts),
        _ => Condition::Unknown,
    }
}

pub(in crate::graph::extract) fn guard(text: &str, node: Node) -> Option<Condition> {
    let attrs: Vec<_> =
        std::iter::successors(node.prev_named_sibling(), |n| n.prev_named_sibling())
            .take_while(|n| {
                matches!(
                    n.kind(),
                    "attribute_item" | "line_comment" | "block_comment"
                )
            })
            .filter(|n| n.kind() == "attribute_item")
            .filter_map(|n| n.named_child(0))
            .filter(|a| a.named_child(0).is_some_and(|id| raw(text, id) == "cfg"))
            .filter_map(|a| a.child_by_field_name("arguments"))
            .map(|args| group(text, args, "cfg", 16))
            .collect();
    (!attrs.is_empty()).then_some(Condition::All(attrs))
}
