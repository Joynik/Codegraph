use codegraph_api::Receiver;
use codegraph_syntax::{ancestors, raw};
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
            | "redirecting_factory_constructor_signature"
            | "getter_signature"
            | "setter_signature"
    )
}
/// Exclude later entries of a local multi-variable declaration.
pub fn initializer(n: Node) -> bool {
    matches!(
        n.kind(),
        "initialized_identifier" | "static_final_declaration"
    ) && n.parent().is_some_and(|p| {
        matches!(
            p.kind(),
            "initialized_identifier_list" | "static_final_declaration_list"
        )
    }) && n.child_by_field_name("value").is_some()
}

pub fn untyped(n: Node) -> Option<Node> {
    if n.kind() == "instantiation_expression" {
        n.child_by_field_name("function")
    } else {
        Some(n)
    }
}

/// Only direct argument expressions can be tear-offs. The resolver must still
/// verify that the identifier names a callable declaration.
pub fn callable(n: Node) -> Option<Node> {
    let expr = match n.kind() {
        "call_expression" | "cascade_call_expression" => n.child_by_field_name("function")?,
        "named_argument" => children(n).find(|c| !matches!(c.kind(), "label" | "comment"))?,
        "identifier"
        | "member_expression"
        | "null_aware_member_expression"
        | "constructor_tearoff"
        | "instantiation_expression"
            if n.parent()?.kind() == "arguments" =>
        {
            n
        }
        _ => return None,
    };
    untyped(expr)
}

pub fn target<'a>(text: &str, n: Node<'a>) -> Option<(Node<'a>, Receiver, bool)> {
    if matches!(
        n.kind(),
        "const_object_expression" | "new_expression" | "constructor_invocation"
    ) {
        let ty = n.child_by_field_name("type")?;
        let mut ids = children(ty).filter(|c| c.kind() == "type_identifier");
        let first = ids.next().unwrap_or(ty);
        let second = ids.next();
        if let Some(method) = n
            .child_by_field_name("constructor")
            .filter(|m| raw(text, *m) != "new")
        {
            let owner = match second {
                Some(id) => format!("{}.{}", raw(text, first), raw(text, id)),
                None => raw(text, first).into(),
            };
            return Some((method, Receiver::Named(owner), false));
        }
        return Some(match second {
            Some(id) => (id, Receiver::Named(raw(text, first).into()), false),
            None => (first, Receiver::Local, false),
        });
    }
    if n.kind() == "cascade_call_expression"
        && let Some(site) = n.child_by_field_name("property")
    {
        return Some((site, Receiver::Unknown, false));
    }
    let callback = !matches!(n.kind(), "call_expression" | "cascade_call_expression");
    let expr = callable(n)?;
    if expr.kind() == "identifier" {
        return Some((expr, Receiver::Local, callback));
    }
    let id = expr.child_by_field_name("property")?;
    // Never copy the source of a receiver chain into the persistent index.
    let receiver = match expr.child_by_field_name("object").and_then(untyped) {
        Some(obj) if obj.kind() == "identifier" => Receiver::Named(raw(text, obj).into()),
        Some(obj)
            if obj.kind() == "member_expression"
                && obj.child_by_field_name("object")?.kind() == "identifier"
                && raw(text, obj.child_by_field_name("property")?)
                    .starts_with(char::is_uppercase) =>
        {
            Receiver::Named(format!(
                "{}.{}",
                raw(text, obj.child_by_field_name("object")?),
                raw(text, obj.child_by_field_name("property")?)
            ))
        }
        Some(obj) if raw(text, obj) == "this" => Receiver::This,
        Some(obj) if raw(text, obj) == "super" => Receiver::Super,
        _ => Receiver::Unknown,
    };
    Some((id, receiver, callback))
}

/// Keep the invocation coordinate even when the source spells the class as super.
pub fn super_constructor(n: Node) -> Option<(Node, Option<Node>)> {
    if n.kind() != "initializer_list_entry" || n.child(0)?.kind() != "super" {
        return None;
    }
    let name = children(n).find(|c| c.kind() == "identifier");
    Some((name.unwrap_or(n.child(0)?), name))
}

/// Ignore grouping parentheses around a closure invoked at its declaration.
pub fn immediately_invoked(mut expression: Node) -> bool {
    while let Some(parent) = expression.parent() {
        if parent.kind() != "parenthesized_expression" {
            return parent.kind() == "call_expression"
                && parent.child_by_field_name("function") == Some(expression);
        }
        expression = parent;
    }
    false
}

/// Match a literal GoRoute path and the outer constructor returned by its builder.
/// Paths stay relative for nested routes. Never pick a widget from a nested argument.
pub fn route<'a, 't>(text: &'a str, n: Node<'t>) -> Option<(&'a str, Node<'t>, &'a str)> {
    if n.kind() != "call_expression" {
        return None;
    }
    let call = n.child_by_field_name("function")?;
    let (prefix, head) = raw(text, call)
        .rsplit_once('.')
        .unwrap_or(("", raw(text, call)));
    if head != "GoRoute" {
        return None;
    }
    let args = n.child_by_field_name("arguments")?;
    let arg = |name: &str| {
        children(args)
            .find(|a| {
                a.kind() == "named_argument"
                    && a.named_child(0)
                        .is_some_and(|l| raw(text, l).trim_end_matches(':').trim() == name)
            })
            .and_then(callable)
    };
    let path = arg("path")?;
    if path.kind() != "string_literal" {
        return None;
    }
    let literal = raw(text, path);
    let quote = literal.chars().next()?;
    if !matches!(quote, '\'' | '"') {
        return None;
    }
    let path = literal.strip_prefix(quote)?.strip_suffix(quote)?;
    if path.is_empty() || path.contains(['$', '\\', '\'', '"', '\n']) {
        return None;
    }
    let body = arg("builder")?.child_by_field_name("body")?;
    let mut expr = body.named_child(0)?;
    if expr.kind() == "block" {
        let mut statements = children(expr).filter(|s| s.kind() != "comment");
        let stmt = statements.next()?;
        if statements.next().is_some() || stmt.kind() != "return_statement" {
            return None;
        }
        expr = stmt.named_child(0)?;
    }
    let class = match expr.kind() {
        "call_expression" => callable(expr)?,
        "const_object_expression" | "new_expression" | "constructor_invocation" => {
            expr.child_by_field_name("type")?
        }
        _ => return None,
    };
    let id = match class.kind() {
        "identifier" | "type_identifier" => class,
        "type" => children(class)
            .filter(|v| v.kind() == "type_identifier")
            .last()?,
        "member_expression" => class.child_by_field_name("property")?,
        _ => return None,
    };
    raw(text, id)
        .trim_start_matches('_')
        .starts_with(char::is_uppercase)
        .then_some((prefix, id, path))
}

/// Resolve each section against the original object, even after a void call.
pub fn cascade_receiver(n: Node) -> Option<Node> {
    if !matches!(n.kind(), "cascade_call_expression" | "cascade_selector") {
        return None;
    }
    if let Some(f) = n.child_by_field_name("function") {
        return f.child_by_field_name("object");
    }
    let cascade = ancestors(n).find(|a| a.kind() == "cascade")?;
    children(cascade).find(|c| c.kind() != "comment")
}

/// The primary signature lives on the class header. Its body is a separate member.
pub fn primary_body(class: Node) -> Option<Node> {
    children(class.child_by_field_name("body")?).find_map(|member| {
        let decl = member.named_child(0)?;
        let sig = decl.child_by_field_name("signature").unwrap_or(decl);
        children(sig)
            .any(|s| s.kind() == "primary_constructor_body_signature")
            .then_some(decl)
    })
}

pub fn redirect(n: Node) -> Option<(Node, Option<Node>)> {
    if n.kind() != "redirection" {
        return None;
    }
    let name = children(n).find(|c| c.kind() == "identifier");
    let site = (0..n.child_count())
        .filter_map(|i| n.child(i as _))
        .find(|c| c.kind() == "this")?;
    Some((name.unwrap_or(site), name))
}

/// A constructor passed as Foo.new has its reference site at the new keyword.
pub fn unnamed_reference(n: Node) -> Option<(Node, Node, Option<Node>)> {
    let expr = callable(n)?;
    if expr.kind() != "constructor_tearoff" {
        return None;
    }
    let mut ids = children(expr).filter(|v| v.kind() == "type_identifier");
    let first = ids.next()?;
    let second = ids.next();
    let site = (0..expr.child_count())
        .filter_map(|i| expr.child(i as _))
        .find(|c| c.kind() == "new")?;
    Some((site, second.unwrap_or(first), second.map(|_| first)))
}
