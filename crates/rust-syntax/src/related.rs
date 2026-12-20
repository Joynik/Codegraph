//! Bounded context for Rust statements that must succeed before a reported site.
use codegraph_syntax::*;
use std::collections::{HashMap, HashSet};
use tree_sitter::Node;

#[derive(Default)]
pub(super) struct Related<'a> {
    types: HashMap<&'a str, Option<Node<'a>>>,
    seen: HashSet<usize>,
}

impl<'a> Related<'a> {
    pub(super) fn collect(root: Node<'a>, text: &'a str) -> Self {
        let mut result = Self::default();
        let mut cursor = root.walk();
        for item in root.named_children(&mut cursor) {
            if matches!(item.kind(), "type_item" | "struct_item")
                && let Some(name) = field(text, item, "name")
            {
                result
                    .types
                    .entry(name)
                    .and_modify(|entry| *entry = None)
                    .or_insert(Some(item));
            }
        }
        result
    }

    pub(super) fn hints(&mut self, site: Node, text: &str) -> Option<String> {
        let function = ancestors(site).find(|n| n.kind() == "function_item")?;
        let body = function.child_by_field_name("body")?;
        let mut hints = Vec::new();
        let mut cursor = body.walk();
        for stmt in body.named_children(&mut cursor).take(16) {
            if stmt.end_byte() > site.start_byte() || hints.len() >= 2 {
                break;
            }
            if !self.seen.insert(stmt.id()) {
                continue;
            }
            let hint = match stmt.kind() {
                "let_declaration"
                    if stmt
                        .child_by_field_name("value")
                        .is_some_and(|n| n.kind() == "try_expression") =>
                {
                    field(text, stmt, "type")
                        .and_then(|name| self.type_hint(text, name))
                        .map(|mut hint| {
                            if let Some(key) = lookup(text, stmt, site) {
                                hint.push(' ');
                                hint.push_str(&key);
                            }
                            hint
                        })
                }
                "expression_statement" => setup(text, function, stmt),
                _ => None,
            };
            if let Some(hint) = hint {
                hints.push(hint);
            }
        }
        (!hints.is_empty()).then(|| hints.join("; "))
    }

    fn type_hint(&self, text: &str, name: &str) -> Option<String> {
        let node = self.types.get(name)?.as_ref()?;
        if name.len() > 48 {
            return None;
        }
        let mut label = format!("{name}@{}", node.start_position().row + 1);
        if let Some(ty) = field(text, *node, "type")
            && ty.len() <= 96
            && ty
                .chars()
                .all(|c| c.is_alphanumeric() || " _:<>,".contains(c))
        {
            label.push('=');
            label.push_str(ty);
            if let Some((child, item)) = ty
                .split(|c: char| !c.is_alphanumeric() && c != '_')
                .find_map(|part| self.types.get(part)?.map(|n| (part, n)))
            {
                label.push_str(&format!(" {child}@{}", item.start_position().row + 1));
            }
        }
        Some(label)
    }
}

fn setup(text: &str, function: Node, stmt: Node) -> Option<String> {
    let expr = stmt.named_child(0)?;
    if expr.kind() != "try_expression" {
        return None;
    }
    let callee = field(text, expr.named_child(0)?, "function")?;
    let name = callee.strip_prefix("self.")?;
    if name.len() > 48 {
        return None;
    }
    let scope = function.parent()?;
    let mut cursor = scope.walk();
    let mut methods = scope
        .named_children(&mut cursor)
        .filter(|n| n.kind() == "function_item" && field(text, *n, "name") == Some(name));
    let method = methods.next()?;
    if methods.next().is_some() || method == function {
        return None;
    }
    let mut label = format!("{name}@{}", method.start_position().row + 1);
    let body = method.child_by_field_name("body")?;
    let mut cursor = body.walk();
    for stmt in body.named_children(&mut cursor).take(12) {
        if let Some(assign) = stmt
            .named_child(0)
            .filter(|n| n.kind() == "assignment_expression")
            && let Some(lhs) = field(text, assign, "left")
            && lhs.starts_with("self.")
            && let Some(rhs) = assign.child_by_field_name("right")
            && rhs.kind() == "try_expression"
            && let Some(call) = rhs.named_child(0)
            && let Some(fun) = field(text, call, "function")
            && lhs.len() + fun.len() <= 64
            && lhs
                .chars()
                .chain(fun.chars())
                .all(|c| c.is_alphanumeric() || "_:.".contains(c))
        {
            label.push_str(&format!(" {lhs}={fun}?@{}", stmt.start_position().row + 1));
            break;
        }
    }
    Some(label)
}

// Follow only an adjacent lookup using the binding returned at the reported site.
fn lookup(text: &str, store: Node, site: Node) -> Option<String> {
    let binding = ancestors(site)
        .take_while(|n| n.kind() != "block")
        .find(|n| n.kind() == "let_declaration")?;
    let pattern = binding.child_by_field_name("pattern")?;
    let key = match pattern.kind() {
        "identifier" => pattern,
        "tuple_struct_pattern" if pattern.named_child_count() == 2 => pattern.named_child(1)?,
        _ => return None,
    };
    let name = field(text, store, "pattern")?;
    if key.kind() != "identifier"
        || name.len() > 32
        || key.byte_range().len() > 32
        || !name.chars().all(|c| c.is_alphanumeric() || c == '_')
    {
        return None;
    }
    let call = binding.next_named_sibling()?.child_by_field_name("value")?;
    if call.kind() != "call_expression" || field(text, call, "function")? != format!("{name}.get") {
        return None;
    }
    let arg = call.child_by_field_name("arguments")?.named_child(0)?;
    let id = raw(text, key);
    let tail = raw(text, arg).strip_prefix(id)?;
    let suffix = if tail.is_empty() {
        ""
    } else if tail.starts_with('.') {
        "…"
    } else {
        return None;
    };
    Some(format!(
        "{name}.get({id}{suffix})@{}",
        call.start_position().row + 1
    ))
}
// Only show simple destructuring. Never copy a guard, literal or adjacent arm.
fn dispatch(site: Node, text: &str) -> Option<String> {
    let arm = ancestors(site)
        .take_while(|n| !matches!(n.kind(), "function_item" | "closure_expression"))
        .find(|n| n.kind() == "match_arm")?;
    if site.start_byte() < arm.child_by_field_name("value")?.start_byte() {
        return None;
    }
    let pattern = arm.child_by_field_name("pattern")?;
    let item = pattern.named_child(0)?;
    if item.kind() != "struct_pattern" || item.end_byte() - item.start_byte() > 128 {
        return None;
    }
    let name = field(text, item, "type")?;
    let fields = raw(text, item)
        .strip_prefix(name)?
        .trim()
        .strip_prefix('{')?
        .strip_suffix('}')?;
    if !name.contains("::")
        || !fields
            .chars()
            .all(|c| c.is_alphabetic() || c.is_whitespace() || "_,.".contains(c))
    {
        return None;
    }
    let fields = fields.split_whitespace().collect::<Vec<_>>().join(" ");
    Some(format!(
        "{name} {{ {fields} }}@{}",
        item.start_position().row + 1
    ))
}

pub fn context<'a>(root: Node<'a>, text: &'a str) -> Box<dyn EvidenceContext<'a> + 'a> {
    Box::new(Related::collect(root, text))
}
impl<'a> EvidenceContext<'a> for Related<'a> {
    fn enrich(&mut self, leaf: Node<'a>, text: &'a str, call: &mut String) {
        if let Some(arm) = dispatch(leaf, text) {
            *call = format!("{arm} ⇒ {call}");
        }
        if let Some(hint) = self.hints(leaf, text) {
            call.push_str(&format!(" [before: {hint}]"));
        }
    }
}
