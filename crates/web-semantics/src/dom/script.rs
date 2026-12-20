//! JavaScript and TypeScript feed the same document queries, including inline scripts.
use super::*;
use codegraph_parser::{ancestors, field};
use codegraph_script_bindings::js_binds;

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
        if codegraph_script_bindings::loop_binding(text, scope, name)
            || scope
                .child_by_field_name("parameters")
                .or_else(|| scope.child_by_field_name("parameter"))
                .is_some_and(|p| js_binds(text, p, name))
        {
            return Some(scope);
        }
        if !matches!(
            scope.kind(),
            "program" | "statement_block" | "for_statement"
        ) {
            continue;
        }
        let mut c = scope.walk();
        for stmt in scope.named_children(&mut c) {
            if stmt.kind() == "import_statement" && js_binds(text, stmt, name) {
                return Some(stmt);
            }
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
    let arg = value(
        text,
        call.child_by_field_name("arguments")?.named_child(0)?,
        0,
    )?;
    let arg = arg.as_str();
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

pub fn observe(m: &mut Module, text: &str, n: Node, origin: Pos) {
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
    if matches!(n.kind(), "jsx_opening_element" | "jsx_self_closing_element")
        && markup::jsx(&m.path)
    {
        markup::react(m, text, n);
    }
    if (n.kind() == "function_declaration"
        || n.kind() == "variable_declarator"
            && n.child_by_field_name("value")
                .is_some_and(|v| matches!(v.kind(), "arrow_function" | "function_expression")))
        && let Some(id) = n
            .child_by_field_name("name")
            .filter(|n| n.kind() == "identifier")
    {
        data(m)
            .functions
            .push((raw(text, id).into(), pos(text, id, origin)));
    }
    if n.kind() == "assignment_expression" {
        actions(m, text, n, origin);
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
            handler: None,
        });
        return;
    }
    actions(m, text, n, origin);
}
fn value(text: &str, n: Node, depth: u8) -> Option<String> {
    if depth > 8 || n.has_error() {
        return None;
    }
    if let Some(v) = literal(text, n) {
        return Some(v.into());
    }
    match n.kind() {
        "identifier" => value(text, constant(text, n)?, depth + 1),
        "parenthesized_expression" => value(text, n.named_child(0)?, depth + 1),
        "binary_expression" if field(text, n, "operator") == Some("+") => {
            let a = value(text, n.child_by_field_name("left")?, depth + 1)?;
            let b = value(text, n.child_by_field_name("right")?, depth + 1)?;
            (a.len() + b.len() <= 512).then(|| a + &b)
        }
        "template_string" => {
            let mut out = String::new();
            let mut c = n.walk();
            for part in n.named_children(&mut c) {
                match part.kind() {
                    "string_fragment" => out.push_str(raw(text, part)),
                    "template_substitution" => {
                        out.push_str(&value(text, part.named_child(0)?, depth + 1)?)
                    }
                    _ => return None,
                }
                if out.len() > 512 {
                    return None;
                }
            }
            Some(out)
        }
        _ => None,
    }
}
fn constant<'a>(text: &str, n: Node<'a>) -> Option<Node<'a>> {
    let decl = binding(text, n, raw(text, n))?;
    if decl.kind() != "variable_declarator"
        || decl.end_byte() > n.start_byte()
        || field(text, decl, "name") != Some(raw(text, n))
    {
        return None;
    }
    // An alias can outlive its declaration through an event handler. Reject
    // writes anywhere in its scope, even when they follow the registration.
    if decl.parent()?.child(0)?.kind() != "const" {
        let scope = decl.parent()?.parent()?;
        if scope.byte_range().len() > 65536 {
            return None;
        }
        let name = raw(text, n);
        let mut changed = false;
        walk(scope, |item| {
            let lhs = match item.kind() {
                "assignment_expression"
                | "augmented_assignment_expression"
                | "for_in_statement" => item.child_by_field_name("left"),
                "update_expression" => item.child_by_field_name("argument"),
                "variable_declarator" if item != decl => item.child_by_field_name("name"),
                _ => None,
            };
            changed |= lhs.is_some_and(|v| js_binds(text, v, name));
        });
        if changed {
            return None;
        }
    }
    decl.child_by_field_name("value")
}
fn resolve<'a>(text: &str, mut n: Node<'a>) -> Option<Node<'a>> {
    for _ in 0..8 {
        if n.kind() != "identifier" {
            return Some(n);
        }
        n = constant(text, n)?;
    }
    None
}
fn target(text: &str, n: Node) -> Option<String> {
    let node = resolve(text, n)?;
    if raw(text, node) == "document.body" && binding(text, node, "document").is_none() {
        return Some("body".into());
    }
    let (selector, all) = query(text, node)?;
    (!all).then_some(selector)
}
fn callback(text: &str, n: Node, origin: Pos) -> Option<Pos> {
    if matches!(n.kind(), "arrow_function" | "function_expression") {
        return Some(pos(text, n, origin));
    }
    if n.kind() != "identifier" {
        return None;
    }
    if let Some(v) =
        constant(text, n).filter(|t| matches!(t.kind(), "arrow_function" | "function_expression"))
    {
        return Some(pos(text, v, origin));
    }
    if binding(text, n, raw(text, n)).is_some() {
        return None;
    }
    for scope in ancestors(n).filter(|s| matches!(s.kind(), "statement_block" | "program")) {
        let mut c = scope.walk();
        if let Some(id) = scope
            .named_children(&mut c)
            .find(|f| {
                f.kind() == "function_declaration" && field(text, *f, "name") == Some(raw(text, n))
            })
            .and_then(|f| f.child_by_field_name("name"))
        {
            return Some(pos(text, id, origin));
        }
    }
    None
}
fn record(
    m: &mut Module,
    text: &str,
    origin: Pos,
    obj: Node,
    at: Node,
    (op, v): (&str, String),
    handler: Option<Pos>,
) {
    let Some(receiver) = resolve(text, obj) else {
        return;
    };
    let site = pos(text, at, origin);
    let receiver_pos = pos(text, receiver, origin);
    if let Some(c) = m
        .language
        .dom
        .as_deref_mut()
        .and_then(|d| d.creations.iter_mut().find(|v| v.node.at == receiver_pos))
    {
        generated::apply(&mut c.node, op, &v);
        c.actions.push(Query {
            at: site,
            selector: String::new(),
            all: false,
            change: Some((op.into(), if op == "html" { "innerHTML".into() } else { v })),
            handler,
        });
    } else if let Some(selector) = target(text, receiver) {
        if op == "html" {
            if let Some(read) = resolve(text, at)
                && field(text, read, "property") == Some("value")
                && let Some(source) = read
                    .child_by_field_name("object")
                    .and_then(|obj| target(text, obj))
            {
                data(m).transfers.push(Transfer {
                    at: site,
                    source,
                    host: selector.clone(),
                });
            } else {
                generated::fragment(m, site, selector.clone(), &v);
            }
        }
        data(m).queries.push(Query {
            at: site,
            selector,
            all: false,
            change: Some((op.into(), if op == "html" { "innerHTML".into() } else { v })),
            handler,
        });
    }
}
fn actions(m: &mut Module, text: &str, n: Node, origin: Pos) -> Option<()> {
    let assignment = n.kind() == "assignment_expression";
    let member = n.child_by_field_name(if assignment { "left" } else { "function" })?;
    let name = field(text, member, "property")?;
    let obj = member.child_by_field_name("object")?;
    let args = n.child_by_field_name(if assignment { "right" } else { "arguments" })?;
    let arg = |i| args.named_child(i);
    let eval = |v| value(text, v, 0);
    let mut put = |obj, at, op, v, handler| record(m, text, origin, obj, at, (op, v), handler);
    if assignment {
        match name {
            "className" | "id" => {
                let key = if name == "id" { "id" } else { "class" };
                put(
                    obj,
                    n,
                    "attribute",
                    eval(args).map_or_else(|| key.into(), |v| format!("{key}={v}")),
                    None,
                )
            }
            "innerHTML" => put(obj, args, "html", eval(args).unwrap_or_default(), None),
            "style" => put(obj, n, "style", "cssText".into(), None),
            _ if field(text, obj, "property") == Some("style") => put(
                obj.child_by_field_name("object")?,
                n,
                "style",
                name.into(),
                None,
            ),
            _ if name.starts_with("on") => put(
                obj,
                n,
                "event",
                name[2..].into(),
                callback(text, args, origin),
            ),
            _ => {}
        }
        return Some(());
    }
    match name {
        "createElement"
            if raw(text, obj) == "document" && binding(text, n, "document").is_none() =>
        {
            let tag = eval(arg(0)?)?;
            if simple(&tag) {
                generated::create(m, pos(text, n, origin), tag.to_ascii_lowercase());
            }
        }
        "appendChild" | "append" | "prepend" | "insertBefore" => {
            let host = target(text, obj)?;
            let mut c = args.walk();
            for child in args.named_children(&mut c).take(
                if matches!(name, "insertBefore" | "appendChild") {
                    1
                } else {
                    usize::MAX
                },
            ) {
                if let Some(init) = resolve(text, child)
                    && let Some(v) = m.language.dom.as_deref_mut().and_then(|d| {
                        d.creations
                            .iter_mut()
                            .find(|v| v.node.at == pos(text, init, origin))
                    })
                {
                    v.host = Some(host.clone());
                }
            }
        }
        "addEventListener" => put(
            obj,
            n,
            "event",
            eval(arg(0)?)?,
            callback(text, arg(1)?, origin),
        ),
        "removeAttribute" => put(
            obj,
            n,
            "attribute",
            format!("remove {}", eval(arg(0)?)?),
            None,
        ),
        "setAttribute" => {
            let key = eval(arg(0)?)?.to_ascii_lowercase();
            if !simple(&key) || matches!(key.as_str(), "nonce" | "value") {
                return None;
            }
            put(
                obj,
                n,
                "attribute",
                eval(arg(1)?).map_or_else(|| key.clone(), |v| format!("{key}={v}")),
                None,
            )
        }
        "setProperty" | "removeProperty" if field(text, obj, "property") == Some("style") => put(
            obj.child_by_field_name("object")?,
            n,
            "style",
            eval(arg(0)?)?,
            None,
        ),
        "add" | "remove" | "toggle" | "replace"
            if field(text, obj, "property") == Some("classList") =>
        {
            let mut c = args.walk();
            for (i, a) in args.named_children(&mut c).enumerate() {
                if name == "toggle" && i > 0 {
                    break;
                }
                if let Some(word) = eval(a).filter(|s| simple(s)) {
                    let op = if name == "replace" {
                        if i == 0 { "remove" } else { "add" }
                    } else {
                        name
                    };
                    put(
                        obj.child_by_field_name("object")?,
                        a,
                        op,
                        format!(".{word}"),
                        None,
                    )
                }
            }
        }
        _ => {}
    }
    Some(())
}
