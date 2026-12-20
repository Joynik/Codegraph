use codegraph_syntax::{field, raw};
use tree_sitter::Node;
// Evaluate with test=false. Other predicates depend on the target and features.
// Only a definite false excludes the item from every production build.
fn cfg_without_tests(text: &str, group: Node, op: &str, depth: u8) -> Option<bool> {
    if depth == 0 {
        return None;
    }
    let mut cursor = group.walk();
    let tokens: Vec<_> = group
        .children(&mut cursor)
        .filter(|n| !n.is_extra() && !matches!(n.kind(), "(" | ")"))
        .collect();
    let mut values = tokens
        .split(|n| n.kind() == ",")
        .filter(|part| !part.is_empty())
        .map(|part| match part {
            [id] if raw(text, *id) == "test" => Some(false),
            [op, inner] if inner.kind() == "token_tree" => {
                cfg_without_tests(text, *inner, raw(text, *op), depth - 1)
            }
            _ => None,
        });
    match op {
        "cfg" => values.next().flatten(),
        "not" => values.next().flatten().map(|v| !v),
        "all" | "any" => {
            let all = op == "all";
            let mut result = Some(all);
            for value in values {
                if value == Some(!all) {
                    return value;
                }
                if value.is_none() {
                    result = None;
                }
            }
            result
        }
        _ => None,
    }
}

// Inspect the attribute path rather than searching arbitrary arguments and doc strings.
pub fn rust_test_item(text: &str, item: Node) -> bool {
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
                Some("cfg") => attr
                    .child_by_field_name("arguments")
                    .is_some_and(|args| cfg_without_tests(text, args, "cfg", 32) == Some(false)),
                _ => false,
            }
        })
}
