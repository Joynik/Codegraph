use crate as typescript;
use codegraph_api::Receiver;
use codegraph_core::graph::Module;
use codegraph_frontend::{Observer, Scan, Sites, call, function};
use codegraph_script_bindings::{js_binds, parameter_binds};
use codegraph_syntax::{BlockBindings, ancestors, block_bindings, field, raw, walk};
use tree_sitter::Node;
fn definition<'a>(m: &Module, text: &str, n: Node<'a>) -> Option<Node<'a>> {
    match n.kind() {
        "function_declaration" | "method_definition" | "generator_function_declaration" => {
            n.child_by_field_name("name")
        }
        _ => typescript::observe::definition(m, text, n),
    }
}
fn class<'a>(text: &'a str, n: Node) -> Option<&'a str> {
    ancestors(n).find_map(|a| match a.kind() {
        "class_declaration" => field(text, a, "name"),
        _ => None,
    })
}
fn call_target<'a>(
    m: &Module,
    text: &str,
    n: Node<'a>,
    bindings: &mut BlockBindings<'a>,
) -> Option<(Node<'a>, Receiver, bool)> {
    let render = matches!(n.kind(), "jsx_opening_element" | "jsx_self_closing_element");
    let fun = if render {
        n.child_by_field_name("name")?
    } else if matches!(n.kind(), "call_expression" | "call") {
        n.child_by_field_name("function")?
    } else {
        return None;
    };
    let fun = codegraph_frontend::unwrap(fun, |kind| {
        matches!(kind, "await_expression" | "parenthesized_expression")
    })?;
    if render && !raw(text, fun).starts_with(char::is_uppercase) {
        return None;
    }
    let (id, receiver) = match fun.kind() {
        "identifier" => (fun, Receiver::Local),
        "member_expression" => {
            let id = ["property", "field", "attribute"]
                .into_iter()
                .find_map(|key| fun.child_by_field_name(key))?;
            let receiver = field(text, fun, "object").or_else(|| field(text, fun, "value"));
            (
                id,
                if receiver == Some("self") || receiver == Some("this") {
                    Receiver::This
                } else if receiver == Some("super") {
                    Receiver::Super
                } else if let Some(obj) = receiver.filter(|s| {
                    m.imports.get(*s).is_some_and(|(_src, v)| v == "*")
                        && !shadowed(m, text, n, s.split('.').next().unwrap_or(s), bindings)
                }) {
                    Receiver::Namespace(obj.into())
                } else {
                    Receiver::Unknown
                },
            )
        }
        _ => return None,
    };
    Some((id, receiver, render))
}
fn shadowed<'tree>(
    m: &Module,
    text: &str,
    n: Node<'tree>,
    name: &str,
    bindings: &mut BlockBindings<'tree>,
) -> bool {
    ancestors(n).any(|a| {
        if let Some(params) = a
            .child_by_field_name("parameters")
            .or_else(|| a.child_by_field_name("parameter"))
            && parameter_binds(text, params, name)
        {
            return true;
        }
        if !matches!(a.kind(), "block" | "statement_block") {
            return false;
        }
        let candidates = block_bindings(a, bindings, |v| {
            matches!(v.kind(), "lexical_declaration" | "variable_declaration")
        });
        candidates.iter().copied().any(|s| {
            if !matches!(s.kind(), "lexical_declaration" | "variable_declaration") {
                return false;
            }
            let mut cursor = s.walk();
            s.named_children(&mut cursor).any(|v| {
                v.child_by_field_name("name")
                    .is_some_and(|pat| js_binds(text, pat, name))
                    && definition(m, text, v).is_none()
            })
        })
    })
}
pub fn collect(
    mut module: Module,
    text: &str,
    tree: Node,
    registrations: &Sites,
    observe: Observer,
    script: Observer,
) -> Module {
    let file_test = codegraph_project::is_test_file(&module.path);
    let mut scan = Scan::default();
    let mut block_bindings = BlockBindings::new();
    let mut js = typescript::Builder::default();
    walk(tree, |n| {
        observe(&mut module, text, n, "typescript");
        typescript::observe::observe(&mut module, text, n);
        script(&mut module, text, n, "typescript");
        structural(&mut module, text, n);
        let callback = n.kind() == "identifier"
            && n.parent()
                .is_some_and(|p| matches!(p.kind(), "arguments" | "jsx_expression"));
        let test_title = typescript::test_title(&module.imports, text, n, file_test);
        let def = test_title.or_else(|| definition(&module, text, n));
        let parent = if matches!(
            n.kind(),
            "call_expression" | "jsx_opening_element" | "jsx_self_closing_element"
        ) || def.is_some()
            || callback
        {
            scan.parent(n)
        } else {
            None
        };
        js.observe(&mut module, text, n, &scan.scopes, def.is_some());
        if let Some(id) = def {
            let owner = parent
                .map(|i: usize| module.functions[i].label())
                .unwrap_or_else(|| class(text, n).unwrap_or("").into());
            let test = file_test || test_title.is_some();
            let scope = n
                .child_by_field_name("value")
                .filter(|v| v.kind() == "call_expression")
                .and_then(|v| v.child_by_field_name("arguments")?.named_child(0))
                .unwrap_or(n);
            let mut item = function(text, id, n, owner, parent, test);
            if test_title.is_some() {
                item.name = format!("test: {}", raw(text, id).trim_matches(['\'', '"', '`']));
            }
            scan.define(&mut module, scope, id, item);
        }
        if let Some((id, mut receiver, render)) = call_target(&module, text, n, &mut block_bindings)
            .or_else(|| {
                (callback && n.kind() == "identifier").then_some((n, Receiver::Local, false))
            })
            && let Some(from) = parent
        {
            if receiver == Receiver::Local
                && shadowed(&module, text, n, raw(text, id), &mut block_bindings)
            {
                receiver = Receiver::Unknown;
            }
            let callback = js.call(
                &module,
                text,
                n,
                from,
                &scan.scopes,
                &mut receiver,
                callback,
                render,
            );
            let effect = if callback {
                None
            } else {
                field(text, n, "function").and_then(crate::observe::effect)
            };
            let mut edge = call(text, id, receiver, callback);
            edge.render = render;
            edge.effect = effect;
            scan.call(&mut module, from, id, edge);
        }
        if matches!(n.kind(), "identifier" | "property_identifier") {
            scan.track(text, n, registrations);
        }
    });
    module.facts = Some(Box::new(js.facts));
    scan.finish(&mut module);
    module
}
fn structural(m: &mut Module, text: &str, n: Node) {
    let kind = match n.kind() {
        "enum_declaration" => "enum",
        "interface_declaration" => "interface",
        "type_alias_declaration" => "type",
        "class_declaration" => "class",
        "method_signature" => "signature",
        _ => "",
    };
    let declaration = if kind.is_empty() {
        None
    } else {
        n.child_by_field_name("name").map(|id| (kind, id))
    };
    codegraph_frontend::record(
        m,
        text,
        n,
        declaration,
        crate::observe::import(text, n),
        if n.kind() == "type_identifier"
            && n.parent().is_some_and(|p| {
                matches!(
                    p.kind(),
                    "type_annotation" | "type_arguments" | "type" | "generic_type" | "array_type"
                )
            })
        {
            ancestors(n).find_map(|v| field(text, v, "name").or_else(|| field(text, v, "pattern")))
        } else {
            None
        },
    );
    crate::observe::relations(m, text, n);
}
