//! Local refinements only live inside a proven branch, case or guard tail.
use super::*;
use inference::Ty;

fn tested<'a>(text: &'a str, n: Node) -> Option<(&'a str, Ty, bool)> {
    if n.kind() != "type_test_expression" {
        return None;
    }
    let name = n.named_child(0).filter(|v| v.kind() == "identifier")?;
    let test = children(n).find(|v| v.kind() == "type_test")?;
    let ty = flow::ty(text, children(test).find(|v| v.kind() == "type")?)?;
    let neg = raw(text, test.named_child(0)?).contains('!');
    Some((raw(text, name), ty, neg))
}

fn exits(body: Node) -> bool {
    let stmt = if body.kind() == "block" {
        children(body).filter(|n| n.kind() != "comment").last()
    } else {
        Some(body)
    };
    stmt.is_some_and(|s| {
        matches!(
            s.kind(),
            "return_statement" | "break_statement" | "continue_statement" | "throw_statement"
        )
    })
}

fn after_guard<'a>(text: &'a str, prev: Node) -> Option<(&'a str, Ty)> {
    if prev.kind() == "if_statement"
        && prev.child_by_field_name("alternative").is_none()
        && exits(prev.child_by_field_name("consequence")?)
    {
        let (name, ty, negative) = tested(text, prev.child_by_field_name("condition")?)?;
        return negative.then_some((name, ty));
    }
    if prev.kind() == "expression_statement"
        && let Some(cast) = prev
            .named_child(0)
            .filter(|v| v.kind() == "type_cast_expression")
        && let Some(id) = cast.named_child(0).filter(|v| v.kind() == "identifier")
    {
        return Some((raw(text, id), cast_type(text, cast)?));
    }
    None
}

pub(super) fn cast_type(text: &str, n: Node) -> Option<Ty> {
    let cast = children(n).find(|c| c.kind() == "type_cast")?;
    flow::ty(text, children(cast).find(|c| c.kind() == "type")?)
}

pub(super) fn at<'a>(text: &'a str, n: Node, mut bind: impl FnMut(&'a str, Ty, usize, bool)) {
    let Some(parent) = n.parent() else {
        return;
    };
    if parent.kind() == "block"
        && n.kind() != "comment"
        && let Some(prev) =
            std::iter::successors(n.prev_named_sibling(), |v| v.prev_named_sibling())
                .find(|v| v.kind() != "comment")
        && let Some((name, ty)) = after_guard(text, prev)
    {
        bind(name, ty, parent.end_byte(), false);
    }
    if parent.kind() == "if_statement"
        && let Some(cond) = parent.child_by_field_name("condition")
    {
        let positive = parent.child_by_field_name("consequence") == Some(n);
        let alternative = parent.child_by_field_name("alternative") == Some(n);
        if (positive || alternative)
            && let Some((name, ty, neg)) = tested(text, cond)
            && neg == alternative
        {
            bind(name, ty, n.end_byte(), false);
        }
        if positive
            && cond.kind() == "logical_and_expression"
            && let Some(left) = cond.named_child(0)
            && let Some((name, ty, false)) = tested(text, left)
            && !raw(text, cond).contains('=')
        {
            bind(name, ty, n.end_byte(), false);
        }
    }
    if matches!(n.kind(), "switch_statement_case" | "switch_expression_case") {
        let switch = if parent.kind() == "switch_block" {
            parent.parent()
        } else {
            Some(parent)
        };
        let Some(pattern) = n.named_child(0) else {
            return;
        };
        let ty = match pattern.kind() {
            "object_pattern" => {
                let mut ty = Ty::named(
                    &children(pattern)
                        .take_while(|v| v.kind() == "type_identifier")
                        .map(|v| raw(text, v))
                        .collect::<Vec<_>>()
                        .join("."),
                );
                if ty.0.is_empty() {
                    return;
                }
                if let Some(args) = children(pattern).find(|c| c.kind() == "type_arguments") {
                    ty.1 = children(args)
                        .map(|a| flow::ty(text, a).unwrap_or_default())
                        .collect();
                }
                ty
            }
            "variable_pattern" => {
                let Some(ty) = children(pattern)
                    .find(|v| v.kind() == "type")
                    .and_then(|v| flow::ty(text, v))
                else {
                    return;
                };
                if let Some(id) = field(text, pattern, "name").filter(|s| *s != "_") {
                    bind(id, ty.clone(), n.end_byte(), true);
                }
                ty
            }
            _ => return,
        };
        if let Some(id) = switch
            .and_then(|s| s.child_by_field_name("condition"))
            .and_then(|v| v.named_child(0))
            .filter(|v| v.kind() == "identifier")
        {
            bind(raw(text, id), ty, n.end_byte(), false);
        }
    }
}
