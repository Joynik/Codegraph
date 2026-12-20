//! Lower direct Command builder chains. Store only normalized source and artifact paths.
use super::*;
use crate::graph::compilation::{Action, Fact, Scope, command, safe};

fn literal(s: &str) -> Option<&str> {
    s.strip_prefix('"')?
        .strip_suffix('"')
        .filter(|s| !s.contains(['"', '\\']))
}

fn argument<'a>(text: &'a str, node: Node<'_>) -> Option<(&'a str, Scope)> {
    let value = raw(text, node);
    if let Some(s) = literal(value) {
        return Some((s, Scope::Project));
    }
    let key = value.trim_start_matches('&');
    let (expr, at) = if node.kind() == "call_expression" {
        (value, node.start_byte())
    } else {
        if !key.chars().all(|c| c.is_alphanumeric() || c == '_') {
            return None;
        }
        let block = ancestors(node).find(|p| p.kind() == "block")?;
        let mut cursor = block.walk();
        let binding = block
            .named_children(&mut cursor)
            .take_while(|d| d.end_byte() <= node.start_byte())
            .filter(|d| d.kind() == "let_declaration" && field(text, *d, "pattern") == Some(key))
            .last()?;
        (field(text, binding, "value")?, binding.start_byte())
    };
    let (receiver, suffix) = expr.rsplit_once(".join(")?;
    let output = literal(suffix.strip_suffix(')')?).filter(|s| safe(s))?;
    let block = ancestors(node).find(|p| p.kind() == "block")?;
    let mut cursor = block.walk();
    let out = block
        .named_children(&mut cursor)
        .take_while(|d| d.end_byte() <= at)
        .filter(|d| d.kind() == "let_declaration" && field(text, *d, "pattern") == Some(receiver))
        .last()
        .and_then(|d| field(text, d, "value"))
        .is_some_and(|s| s.contains("env::var_os(\"OUT_DIR\")") || s.contains("env!(\"OUT_DIR\")"));
    Some((
        output,
        if out {
            Scope::OutputDirectory
        } else {
            Scope::Binding(at)
        },
    ))
}

fn parse(text: &str, n: Node) -> Option<(Action, Scope)> {
    if n.kind() == "macro_invocation" {
        if field(text, n, "macro")? != "include_bytes" {
            return None;
        }
        let path = raw(text, n)
            .strip_prefix("include_bytes!(concat!(env!(\"OUT_DIR\"),")?
            .trim()
            .strip_suffix("))")?;
        let output = literal(path)?.strip_prefix('/')?;
        return safe(output).then(|| (Action::Embed(output.into()), Scope::OutputDirectory));
    }
    if !matches!(
        field(text, n, "function")?,
        "Command::new" | "std::process::Command::new" | "tokio::process::Command::new"
    ) {
        return None;
    }
    let first = n.child_by_field_name("arguments")?.named_child(0)?;
    let (tool, tool_scope) = argument(text, first)?;
    let mut scope = Scope::Project;
    let mut words = vec![tool];
    let mut current = n;
    for _ in 0..64 {
        let field_node = current
            .parent()
            .filter(|p| p.kind() == "field_expression")?;
        current = field_node
            .parent()
            .filter(|p| p.kind() == "call_expression")?;
        let args = current.child_by_field_name("arguments")?;
        match field(text, field_node, "field")? {
            "args" => {
                let array = args.named_child(0)?;
                if array.kind() != "array_expression" {
                    return None;
                }
                let mut cursor = array.walk();
                for item in array.named_children(&mut cursor).filter(|i| !i.is_extra()) {
                    if words.len() >= 512 {
                        return None;
                    }
                    let (arg, origin) = argument(text, item).unwrap_or(("", Scope::Project));
                    if words.last() == Some(&"-o") {
                        scope = origin;
                    }
                    words.push(arg);
                }
            }
            "arg" => {
                let (arg, origin) =
                    argument(text, args.named_child(0)?).unwrap_or(("", Scope::Project));
                if words.last() == Some(&"-o") {
                    scope = origin;
                }
                words.push(arg);
            }
            "spawn" | "status" | "output" => {
                return command(&words).map(|cmd| (cmd, scope)).or_else(|| {
                    (safe(tool) && literal(raw(text, first)).is_none())
                        .then(|| (Action::Launch(tool.to_owned()), tool_scope))
                });
            }
            "current_dir" if literal(raw(text, first)).is_none() => {}
            "env" | "stdout" | "stderr" | "stdin" => {}
            _ => return None,
        }
    }
    None
}

pub(in crate::graph::extract) fn observe(m: &mut Module, text: &str, n: Node) {
    if m.builds.len() < 256
        && let Some((action, scope)) = parse(text, n)
    {
        m.builds.push(Fact {
            site: coordinates(text, n),
            action,
            scope,
        })
    }
}
