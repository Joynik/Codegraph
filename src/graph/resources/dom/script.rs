//! JavaScript and TypeScript feed the same document queries, including inline scripts.
use super::*;
use crate::syntax::{ancestors, field, js_binds};

fn literal<'a>(text: &'a str, n: Node) -> Option<&'a str> {
    if !matches!(n.kind(), "string" | "template_string") || n.has_error() {
        return None;
    }
    let value = raw(text, n);
    let s = value.get(1..value.len().checked_sub(1)?)?;
    (!s.is_empty() && s.len() <= 512 && !s.contains('\\') && !s.contains("${")).then_some(s)
}

fn binding<'a>(text: &str, site: Node<'a>, name: &str) -> Option<Node<'a>> {
    for scope in ancestors(site) {
        if scope
            .child_by_field_name("parameters")
            .or_else(|| scope.child_by_field_name("parameter"))
            .is_some_and(|p| js_binds(text, p, name))
        {
            return Some(scope);
        }
        if !matches!(scope.kind(), "program" | "statement_block") {
            continue;
        }
        let mut c = scope.walk();
        for stmt in scope.named_children(&mut c) {
            if !matches!(stmt.kind(), "lexical_declaration" | "variable_declaration") {
                continue;
            }
            let mut d = stmt.walk();
            for decl in stmt.named_children(&mut d) {
                if decl
                    .child_by_field_name("name")
                    .is_some_and(|v| js_binds(text, v, name))
                {
                    return Some(decl);
                }
            }
        }
    }
    None
}
fn query(text: &str, call: Node) -> Option<(String, bool)> {
    let f = call.child_by_field_name("function")?;
    if !matches!(
        field(text, f, "object")?,
        "document" | "window.document" | "globalThis.document"
    ) {
        return None;
    }
    let global = field(text, f, "object")?.split('.').next()?;
    if binding(text, call, global).is_some() {
        return None;
    }
    let method = field(text, f, "property")?;
    let arg = literal(text, call.child_by_field_name("arguments")?.named_child(0)?)?;
    let all = matches!(
        method,
        "querySelectorAll" | "getElementsByClassName" | "getElementsByTagName"
    );
    let s = match method {
        "querySelector" | "querySelectorAll" => arg.to_owned(),
        "getElementById" if simple(arg) => format!("#{arg}"),
        "getElementsByClassName" if arg.split_ascii_whitespace().all(simple) => arg
            .split_ascii_whitespace()
            .map(|s| format!(".{s}"))
            .collect(),
        "getElementsByTagName" if simple(arg) || arg == "*" => arg.into(),
        _ => return None,
    };
    Some((s, all))
}
fn simple(s: &str) -> bool {
    !s.is_empty()
        && s.chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '_' | '-'))
}

pub(in crate::graph) fn observe(m: &mut Module, text: &str, n: Node, origin: Pos) {
    if n.kind() == "import_statement" {
        if !raw(text, n).starts_with("import type ")
            && let Some(source) = n
                .child_by_field_name("source")
                .and_then(|s| literal(text, s))
        {
            data(m).imports.push(source.into());
        }
        return;
    }
    if n.kind() != "call_expression" {
        return;
    }
    if let Some((selector, all)) = query(text, n) {
        data(m).queries.push(Query {
            selector,
            all,
            at: pos(text, n, origin),
            change: None,
        });
        return;
    }
    let Some(f) = n.child_by_field_name("function") else {
        return;
    };
    let Some(action @ ("add" | "remove" | "toggle" | "replace")) = field(text, f, "property")
    else {
        return;
    };
    let Some(list) = f.child_by_field_name("object") else {
        return;
    };
    if field(text, list, "property") != Some("classList") {
        return;
    }
    let Some(object) = list.child_by_field_name("object") else {
        return;
    };
    let call = if object.kind() == "identifier" {
        let Some(decl) = binding(text, n, raw(text, object)) else {
            return;
        };
        if decl.kind() != "variable_declarator"
            || decl.start_byte() >= n.start_byte()
            || field(text, decl, "name") != Some(raw(text, object))
            || !decl
                .parent()
                .is_some_and(|v| v.child(0).is_some_and(|k| k.kind() == "const"))
        {
            return;
        }
        let Some(init) = decl.child_by_field_name("value") else {
            return;
        };
        init
    } else {
        object
    };
    let Some((selector, false)) = query(text, call) else {
        return;
    };
    let Some(args) = n.child_by_field_name("arguments") else {
        return;
    };
    let mut c = args.walk();
    for (i, arg) in args.named_children(&mut c).enumerate() {
        if action == "toggle" && i > 0 {
            break;
        }
        if let Some(word) = literal(text, arg).filter(|v| simple(v)) {
            let op = if action == "replace" {
                if i == 0 { "remove" } else { "add" }
            } else {
                action
            };
            data(m).queries.push(Query {
                selector: selector.clone(),
                all: false,
                at: pos(text, arg, origin),
                change: Some((op.into(), format!(".{word}"))),
            });
        }
    }
}
