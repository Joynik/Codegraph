//! Structural evidence and local syntax rules for the shared frontend walk.
use codegraph_core::graph::{Effect, Module, Relation};
use codegraph_syntax::{ancestors, coordinates, field, raw};
use tree_sitter::Node;

use codegraph_python_syntax::python_import;
pub fn definition(n: Node) -> Option<Node> {
    match n.kind() {
        "lambda"
            if n.parent().is_some_and(|a| {
                a.kind() == "assignment" && a.child_by_field_name("right") == Some(n)
            }) =>
        {
            n.parent()?
                .child_by_field_name("left")
                .filter(|id| id.kind() == "identifier")
        }
        _ => None,
    }
}
pub fn import(text: &str, n: Node) -> Option<(String, (String, String))> {
    match n.kind() {
        "aliased_import" | "dotted_name"
            if matches!(
                n.parent()?.kind(),
                "import_from_statement" | "import_statement"
            ) =>
        {
            let statement = n.parent()?;
            if statement.parent()?.kind() != "module"
                || statement.child_by_field_name("module_name") == Some(n)
            {
                return None;
            }
            python_import(text, n)
        }
        _ => None,
    }
}

pub fn observe(m: &mut Module, text: &str, n: Node) {
    if let Some((binding, source)) = import(text, n) {
        // Repeated bindings with competing sources require server resolution.
        m.imports
            .entry(binding)
            .and_modify(|old| {
                if *old != source {
                    *old = (String::new(), String::new());
                }
            })
            .or_insert(source);
    }
    match n.kind() {
        "class_definition" => {
            if let Some(owner) = field(text, n, "name")
                && let Some(bases) = n.child_by_field_name("superclasses")
                && bases.named_child_count() == 1
                && let Some(base) = bases.named_child(0).filter(|b| b.kind() == "identifier")
            {
                m.bases.insert(owner.into(), raw(text, base).into());
            }
        }
        _ => {}
    }
}
pub fn relations(m: &mut Module, text: &str, n: Node) {
    let mut add = |kind: &str, symbol: &str, detail: &str, at: Node| {
        let (line, column) = coordinates(text, at);
        m.relations.push(Relation {
            kind: kind.into(),
            symbol: symbol.into(),
            detail: detail.into(),
            line,
            column,
        });
    };
    match n.kind() {
        "decorator" | "await" => {
            let owner = if n.kind() == "decorator" {
                n.parent().and_then(|a| a.child_by_field_name("definition"))
            } else {
                ancestors(n).find(|a| a.kind() == "function_definition")
            };
            if let Some(name) = owner.and_then(|a| field(text, a, "name"))
                && let Some(expr) = n.named_child(0)
            {
                let id = expr.child_by_field_name("function").unwrap_or(expr);
                if matches!(id.kind(), "identifier" | "attribute")
                    && raw(text, id)
                        .chars()
                        .all(|c| c.is_alphanumeric() || matches!(c, '_' | '.'))
                {
                    add(n.kind(), name, raw(text, id), id);
                }
            }
        }
        "class_definition" => {
            if let (Some(owner), Some(bases)) = (
                field(text, n, "name"),
                n.child_by_field_name("superclasses"),
            ) {
                let mut cur = bases.walk();
                for base in bases
                    .named_children(&mut cur)
                    .filter(|v| matches!(v.kind(), "identifier" | "attribute"))
                {
                    add("extends", owner, raw(text, base), base);
                }
            }
        }
        _ => {}
    }
}
pub fn effect(module: &Module, text: &str, node: Node, callee: &str) -> Option<Effect> {
    use Effect::*;
    if let Some(e) = crate::effect(module, text, node, callee) {
        return Some(e);
    }
    if !matches!(callee, "open" | "io.open") {
        return None;
    }
    Some({
        let args = node.child_by_field_name("arguments")?;
        let mut cursor = args.walk();
        let mut arguments = args.named_children(&mut cursor);
        arguments.next()?;
        let mut mode = "r";
        for arg in arguments {
            if arg.kind() == "keyword_argument" && field(text, arg, "name") != Some("mode") {
                continue;
            }
            let value = arg.child_by_field_name("value").unwrap_or(arg);
            if value.kind() != "string" {
                return None;
            }
            mode = raw(text, value);
            break;
        }
        if mode.contains(['w', 'a', 'x', '+']) {
            Write
        } else {
            Read
        }
    })
}
