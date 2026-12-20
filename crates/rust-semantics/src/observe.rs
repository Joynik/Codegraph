//! Structural evidence and local syntax rules for the shared frontend walk.
use crate::lower::{self as rust, RustImports, rust_use};
use codegraph_core::graph::modules;
use codegraph_core::graph::{Effect, Module, Relation};
use codegraph_syntax::bindings::LocalImports;
use codegraph_syntax::{ancestors, coordinates, field, raw};
use tree_sitter::Node;
pub fn observe(
    module: &mut Module,
    text: &str,
    n: Node,
    rust_imports: &mut LocalImports,
    inference: &mut rust::infer::Builder,
) {
    if n.kind() == "block"
        || n.kind() == "declaration_list" && n.parent().is_some_and(|p| p.kind() == "mod_item")
    {
        rust_imports.rust_scope(text, n);
    }
    if matches!(
        n.kind(),
        "function_item" | "struct_item" | "enum_item" | "type_item" | "impl_item"
    ) {
        let index = module.functions.len();
        inference.declaration(text, n, index);
        if n.kind() == "function_item"
            && let Some(sig) = inference.facts.returns.get_mut(&index)
        {
            sig.output.qualify(&|name| rust_imports.type_path(n, name));
            if !module.inline.is_empty() {
                for parameter in &mut sig.parameters {
                    parameter.qualify(&|name| rust_imports.type_path(n, name));
                }
            }
        }
        if n.kind() == "struct_item"
            && !module.inline.is_empty()
            && let Some(key) = field(text, n, "name")
            && let Some((_, fields)) = inference.facts.fields.get_mut(key)
        {
            for ty in fields.values_mut() {
                ty.qualify(&|name| rust_imports.type_path(n, name));
            }
        }
    }
    structure(module, text, n);
}
pub fn structure(module: &mut Module, text: &str, n: Node) {
    if matches!(n.kind(), "call_expression" | "macro_invocation") {
        rust::commands::observe(module, text, n);
    }
    let m = module;
    match n.kind() {
        "mod_item"
            if let Some(body) = n.child_by_field_name("body")
                && let Some(name) = field(text, n, "name") =>
        {
            let (line, col) = coordinates(text, body);
            let end = body.end_position();
            let end_col = text[body.end_byte() - end.column..body.end_byte()]
                .chars()
                .count()
                + 1;
            let (imports, globs) = rust::namespace_imports(text, body);
            m.inline.push(modules::Namespace {
                imports,
                globs,
                name: name.into(),
                start: (line, col),
                end: (end.row + 1, end_col),
            });
        }
        "mod_item"
            if n.parent().is_some_and(|p| p.kind() == "source_file")
                && n.child_by_field_name("body").is_none() =>
        {
            if let Some(name) = field(text, n, "name") {
                rust::module_declaration(m, text, n, name);
            }
        }
        "use_declaration" if n.parent().is_some_and(|p| p.kind() == "source_file") => {
            if let Some(item) = n.child_by_field_name("argument") {
                rust_use(m, text, item, raw(text, n).starts_with("pub"));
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
    if n.kind() == "macro_invocation"
        && (matches!(
            field(text, n, "macro"),
            Some("bitflags::bitflags" | "::bitflags::bitflags")
        ) || field(text, n, "macro")
            .and_then(|name| m.imports.get(name))
            .is_some_and(|(path, name)| path == "bitflags" && name == "bitflags"))
        && !ancestors(n).any(|a| matches!(a.kind(), "function_item" | "macro_definition"))
        && let Some(body) = n.named_child(1).filter(|b| b.kind() == "token_tree")
    {
        // Read only explicit top-level declarations in the bitflags grammar.
        let mut cursor = body.walk();
        for token in body
            .children(&mut cursor)
            .filter(|v| raw(text, *v) == "struct")
        {
            if let Some(id) = token.next_sibling().filter(|v| v.kind() == "identifier")
                && id.next_sibling().is_some_and(|v| v.kind() == ":")
            {
                add("struct", raw(text, id), "", id);
            }
        }
    }
    match n.kind() {
        "function_item" | "function_signature_item"
            if let Some(id) = n.child_by_field_name("name")
                && let Some(owner) = n.parent().and_then(|body| body.parent()) =>
        {
            let method = raw(text, id);
            if owner.kind() == "trait_item"
                && let Some(name) = field(text, owner, "name")
            {
                add("trait-method", &format!("{name}.{method}"), "", id);
            } else if owner.kind() == "impl_item"
                && let (Some(ty), Some(base)) =
                    (field(text, owner, "type"), field(text, owner, "trait"))
            {
                add(
                    "implements-method",
                    &format!("{ty}.{method}"),
                    &format!("{base}.{method}"),
                    id,
                );
            }
        }
        "enum_variant"
            if let Some(id) = n.child_by_field_name("name")
                && let Some(owner) = ancestors(n)
                    .find(|p| p.kind() == "enum_item")
                    .and_then(|e| field(text, e, "name")) =>
        {
            add("variant", &format!("{owner}.{}", raw(text, id)), "", id);
        }
        "const_item"
            if let Some(parent) = n.parent().and_then(|p| p.parent())
                && parent.kind() == "impl_item"
                && let (Some(owner), Some(name), Some(ty)) = (
                    field(text, parent, "type"),
                    field(text, n, "name"),
                    field(text, n, "type"),
                ) =>
        {
            add(
                "associated-constant",
                &format!("{}.{}", owner.split('<').next().unwrap_or(owner), name),
                ty,
                n,
            );
        }
        "impl_item" => {
            if let Some(owner) = field(text, n, "type") {
                if let Some(base) = field(text, n, "trait") {
                    add("implements", owner, base, n);
                } else {
                    add("impl", owner, "", n);
                }
            }
        }
        _ => {}
    }
}
pub fn effect(callee: &str) -> Option<Effect> {
    use Effect::*;
    Some(match callee {
        name if name.ends_with(".write_all") || name.ends_with(".persist") => Write,
        "std::fs::write" | "fs::write" | "std::fs::File::create" | "File::create" => Write,
        "std::fs::read" | "std::fs::read_to_string" | "fs::read" | "fs::read_to_string" => Read,
        "fs::remove_file" | "std::fs::remove_file" => Delete,
        "Command::new" | "std::process::Command::new" => Process,
        "reqwest::get" => Network,
        "app.emit" | "window.emit" => Event,
        "db.execute" | "cursor.execute" | "connection.execute" | "db.query" => Database,
        _ => return None,
    })
}
