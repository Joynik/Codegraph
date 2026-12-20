use crate::lower as rust;
use codegraph_api::Receiver;
use codegraph_api::{Frontend, Relation};
use codegraph_core::graph::Module;
use codegraph_core::graph::{Function, inference};
use codegraph_frontend::{Observer, Scan, Sites, call, function};
use codegraph_syntax::bindings::LocalImports;
use codegraph_syntax::coordinates;
use codegraph_syntax::{BlockBindings, ancestors, field, parameter_binds, raw, walk};
use rust::RustImports;
use rust::{macro_call, variants};
use rust::{rust_operation, rust_receiver};
use std::collections::HashMap;
use tree_sitter::Node;
fn class<'a>(text: &'a str, n: Node) -> Option<&'a str> {
    ancestors(n).find_map(|a| match a.kind() {
        "impl_item" => field(text, a, "type"),
        "trait_item" => field(text, a, "name"),
        _ => None,
    })
}
fn call_target<'a>(
    m: &Module,
    text: &str,
    n: Node<'a>,
    bindings: &mut BlockBindings<'a>,
) -> Option<(Node<'a>, Receiver, bool)> {
    if n.kind() != "call_expression" {
        return None;
    }
    let render = false;
    let fun = n.child_by_field_name("function")?;
    let fun = codegraph_frontend::unwrap(fun, |kind| {
        matches!(
            kind,
            "await_expression" | "parenthesized_expression" | "generic_function"
        )
    })?;
    let (id, receiver) = match fun.kind() {
        "identifier" => (fun, Receiver::Local),
        "scoped_identifier" => {
            let path = fun.child_by_field_name("path")?;
            let qualifier = if matches!(path.kind(), "generic_type" | "generic_type_with_turbofish")
            {
                field(text, path, "type")?
            } else {
                raw(text, path)
            };
            if qualifier == "Default"
                && field(text, fun, "name") == Some("default")
                && !m.imports.contains_key("Default")
                && let Some(update) = n.parent().filter(|v| v.kind() == "base_field_initializer")
                && let Some(outer) = update
                    .parent()?
                    .parent()
                    .filter(|v| v.kind() == "struct_expression")
                && let Some(owner) = field(text, outer, "name")
            {
                return Some((
                    fun.child_by_field_name("name")?,
                    Receiver::TraitMethod(owner.into(), qualifier.into()),
                    false,
                ));
            }
            (
                fun.child_by_field_name("name")?,
                rust_receiver(qualifier, n),
            )
        }
        "field_expression" => {
            let id = ["property", "field", "attribute"]
                .into_iter()
                .find_map(|key| fun.child_by_field_name(key))?;
            let receiver = field(text, fun, "object").or_else(|| field(text, fun, "value"));
            (
                id,
                if receiver == Some("self") {
                    Receiver::This
                } else if receiver == Some("super") {
                    Receiver::Super
                } else {
                    receiver
                        .and_then(|name| rust::typed_receiver(text, n, name, bindings))
                        .unwrap_or(Receiver::Unknown)
                },
            )
        }
        _ => return None,
    };
    Some((id, receiver, render))
}
fn shadowed<'tree>(
    _m: &Module,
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
        if a.kind() == "for_expression"
            && a.child_by_field_name("body")
                .is_some_and(|body| body.start_byte() <= n.start_byte())
            && a.child_by_field_name("pattern")
                .is_some_and(|pat| parameter_binds(text, pat, name))
        {
            return true;
        }
        if !matches!(a.kind(), "block" | "statement_block") {
            return false;
        }
        let candidates = block_bindings(a, bindings);
        candidates.iter().copied().any(|s| {
            if s.kind() == "let_declaration" {
                return s.end_byte() <= n.start_byte()
                    && s.child_by_field_name("pattern")
                        .is_some_and(|pat| parameter_binds(text, pat, name));
            }
            false
        })
    })
}
pub fn collect(
    mut module: Module,
    text: &str,
    tree: Node,
    registrations: &Sites,
    observe: Observer,
) -> Module {
    let file_test = codegraph_project::is_test_file(&module.path);
    let mut scan = Scan::default();
    let mut block_bindings = BlockBindings::new();
    let mut inference = rust::infer::Builder::default();
    let mut rust_imports = LocalImports::default();
    let mut arms = HashMap::new();
    walk(tree, |n| {
        observe(&mut module, text, n, "rust");
        crate::observe::observe(&mut module, text, n, &mut rust_imports, &mut inference);
        structural(&mut module, text, n);
        if n.kind() == "match_arm"
            && let Some(pattern) = n.child_by_field_name("pattern")
            && let Some(value) = n.child_by_field_name("value")
            && let Some(from) = ancestors(n).find_map(|a| scan.scopes.get(&a.id()).copied())
        {
            let mut names = Vec::new();
            variants(text, pattern, &mut names);
            let (line, column) = coordinates(text, pattern);
            for symbol in &names {
                let f: &Function = &module.functions[from];
                module.relations.push(Relation {
                    kind: "match".into(),
                    symbol: symbol.clone(),
                    detail: f.label(),
                    line,
                    column,
                });
            }
            arms.insert(value.id(), (from, names));
        }
        let qualified_callback = n.kind() == "identifier"
            && n.parent().is_some_and(|p| {
                p.kind() == "scoped_identifier"
                    && p.child_by_field_name("name") == Some(n)
                    && p.parent().is_some_and(|a| a.kind() == "arguments")
            });
        let callback = qualified_callback
            || n.kind() == "identifier" && n.parent().is_some_and(|p| p.kind() == "arguments");
        let in_macro = macro_call(&module, text, n);
        let qualified_macro = in_macro
            && n.prev_sibling()
                .is_some_and(|p| matches!(p.kind(), "." | "::"));
        let def = if n.kind() == "function_item" {
            n.child_by_field_name("name")
        } else {
            None
        };
        let parent = if in_macro || n.kind() == "call_expression" || def.is_some() || callback {
            scan.parent(n)
        } else {
            None
        };
        if let Some(id) = def {
            if let Some(guard) = rust::conditions::guard(text, n) {
                inference
                    .facts
                    .conditions
                    .insert(module.functions.len(), guard);
            }
            let owner = parent
                .map(|i: usize| module.functions[i].label())
                .unwrap_or_else(|| class(text, n).unwrap_or("").into());
            if !owner.is_empty() {
                let index = module.functions.len();
                let base = inference.facts.generic_owners.get(&index).unwrap_or(&owner);
                if let Some(full) = rust_imports.type_path(n, base) {
                    if let Some(sig) = inference.facts.returns.get_mut(&index)
                        && let Some(ty) = sig.owner.as_mut()
                    {
                        ty.0 = full.clone();
                    }
                    inference.facts.generic_owners.insert(index, full);
                }
            }
            let test = file_test
                || std::iter::once(n)
                    .chain(ancestors(n))
                    .any(|item| codegraph_rust_syntax::rust_test_item(text, item));
            let item = function(text, id, n, owner, parent, test);
            scan.define(&mut module, n, id, item);
        }
        if let Some((id, mut receiver, _)) = call_target(&module, text, n, &mut block_bindings)
            .or_else(|| {
                (callback && n.kind() == "identifier" || in_macro).then_some((
                    n,
                    Receiver::Local,
                    false,
                ))
            })
            && let Some(from) = parent
        {
            let local_imports = &rust_imports;
            let name = raw(text, id);
            if qualified_macro {
                receiver = rust::macro_path(text, n).unwrap_or(Receiver::Unknown);
            }
            if qualified_callback {
                receiver = n
                    .parent()
                    .and_then(|p| field(text, p, "path"))
                    .map(|p| Receiver::Named(p.into()))
                    .unwrap_or(Receiver::Unknown);
            }
            if let Receiver::Named(path) | Receiver::Typed(path) = &mut receiver
                && let Some(full) = rust_imports.type_path(n, path)
            {
                *path = full;
            }
            if receiver == Receiver::Local {
                if shadowed(&module, text, n, name, &mut block_bindings) {
                    receiver = Receiver::Unknown;
                } else if let Some(local) = local_imports.lookup(n, name) {
                    receiver = local;
                }
            }
            if matches!(name, "push" | "insert" | "or_insert_with") && n.kind() == "call_expression"
            {
                inference.observe_insert(text, n, &mut block_bindings);
            }
            let first = inference.facts.expressions.len();
            if !callback
                && receiver == Receiver::Unknown
                && let Some(key) = inference.receiver(text, n, &mut block_bindings)
            {
                receiver = Receiver::Inferred(key, Frontend::named("Rust"));
            }
            let (line, col) = coordinates(text, id);
            if !callback
                && matches!(name, "into" | "from" | "try_into" | "try_from" | "parse")
                && n.kind() == "call_expression"
            {
                inference.conversion(text, n, (line, col), &receiver, &mut block_bindings);
            }
            if !callback
                && matches!(receiver, Receiver::Named(_))
                && n.kind() == "call_expression"
                && !matches!(name, "new" | "from" | "try_from" | "default")
                && name.starts_with(char::is_lowercase)
            {
                inference.qualified_argument(text, n, (line, col), &mut block_bindings);
            }
            if !module.inline.is_empty() {
                for expr in &mut inference.facts.expressions[first..] {
                    if let inference::Expr::Known(ty) = expr {
                        ty.qualify(&|name| rust_imports.type_path(n, name));
                    }
                }
            }
            if !arms.is_empty()
                && !callback
                && !in_macro
                && let Some((scope, names)) = std::iter::once(n)
                    .chain(ancestors(n))
                    .find_map(|a| arms.get(&a.id()))
                && *scope == from
            {
                for symbol in names {
                    module.relations.push(Relation {
                        kind: "arm-call".into(),
                        symbol: symbol.clone(),
                        detail: name.into(),
                        line,
                        column: col,
                    });
                }
            }
            let effect = if callback {
                None
            } else {
                field(text, n, "function").and_then(crate::observe::effect)
            };
            let mut edge = call(text, id, receiver, callback);
            edge.operation = if n.kind() == "call_expression" {
                rust_operation(text, n, name)
            } else {
                None
            };
            edge.effect = effect;
            scan.call(&mut module, from, id, edge);
        }
        if matches!(n.kind(), "identifier" | "field_identifier") {
            scan.track(text, n, registrations);
        }
    });
    module.facts = Some(Box::new(inference.facts));
    scan.finish(&mut module);
    module
}
fn structural(m: &mut Module, text: &str, n: Node) {
    let kind = match n.kind() {
        "struct_item" => "struct",
        "enum_item" => "enum",
        "trait_item" => "trait",
        "type_item" => "type",
        "function_signature_item" => "signature",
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
        None,
        if n.kind() == "type_identifier"
            && n.parent().is_some_and(|p| {
                matches!(
                    p.kind(),
                    "field_declaration"
                        | "parameter"
                        | "reference_type"
                        | "type_arguments"
                        | "function_item"
                        | "type"
                        | "generic_type"
                        | "array_type"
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

use codegraph_rust_syntax::block_bindings;

/// Share only declaration, import and bridge observations with Native.
/// Function discovery, call targets and type inference belong to the worker.
pub fn supplement(module: &mut Module, text: &str, tree: Node, observe: Observer) {
    walk(tree, |n| {
        observe(module, text, n, "rust");
        crate::observe::structure(module, text, n);
        structural(module, text, n);
    });
}
