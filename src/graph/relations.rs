//! Structural evidence is independent of call resolution and never implies execution.
use super::{
    Module,
    extract::{coordinates, import},
};
use crate::syntax::{ancestors, field, raw};
use serde::{Deserialize, Serialize};
use tree_sitter::Node;

#[derive(Clone, Serialize, Deserialize)]
pub struct Relation {
    pub kind: String,
    pub symbol: String,
    pub detail: String,
    pub line: usize,
    pub column: usize,
}

pub(super) fn record(m: &mut Module, text: &str, n: Node) {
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
    if let Some((name, (src, original))) = import(text, n) {
        add("import", &name, &format!("{original} from {src}"), n);
    }
    if n.kind() == "call_expression"
        && field(text, n, "function") == Some("import")
        && let Some(path) = n
            .child_by_field_name("arguments")
            .and_then(|a| a.named_child(0))
            .filter(|p| p.kind() == "string")
    {
        add(
            "import",
            raw(text, path).trim_matches(['\'', '"']),
            "dynamic",
            path,
        );
    }
    if n.kind() == "jsx_attribute"
        && let Some(key) = n.named_child(0)
        && raw(text, key).starts_with("on")
        && let Some(handler) = n.named_child(1).and_then(|a| a.named_child(0))
        && matches!(handler.kind(), "arrow_function" | "function_expression")
        && let Some(tag) = n.parent().and_then(|t| field(text, t, "name"))
    {
        add("handler", raw(text, key), tag, key);
    }
    let kind = match n.kind() {
        "struct_item" => "struct",
        "enum_item" | "enum_declaration" => "enum",
        "trait_item" => "trait",
        "interface_declaration" => "interface",
        "type_alias_declaration" | "type_item" => "type",
        "class_definition" | "class_declaration" => "class",
        "function_signature_item" | "method_signature" => "signature",
        _ => "",
    };
    if !kind.is_empty()
        && let Some(id) = n.child_by_field_name("name")
    {
        add(kind, raw(text, id), "", id);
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
        "property_signature"
            if n.child_by_field_name("type").is_some_and(|v| {
                v.named_child(0)
                    .is_some_and(|t| t.kind() == "function_type")
            }) =>
        {
            if let Some(id) = n.child_by_field_name("name") {
                add("signature", raw(text, id), "", id);
            }
        }
        "decorator" | "await" if crate::language(&m.path) == Some("python") => {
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
        "implements_clause" | "extends_clause" | "extends_type_clause" => {
            if let Some(owner) = ancestors(n).find_map(|v| field(text, v, "name")) {
                let mut cur = n.walk();
                for child in n
                    .named_children(&mut cur)
                    .filter(|v| !matches!(v.kind(), "type_arguments" | "comment"))
                {
                    add(
                        if n.kind() == "implements_clause" {
                            "implements"
                        } else {
                            "extends"
                        },
                        owner,
                        raw(text, child),
                        child,
                    );
                }
            }
        }
        "export_statement" => {
            if let Some(decl) = n.child_by_field_name("declaration") {
                if let Some(id) = decl.child_by_field_name("name") {
                    add("export", raw(text, id), "", id);
                } else if decl.kind() == "lexical_declaration" {
                    let mut cur = decl.walk();
                    for child in decl.named_children(&mut cur) {
                        if let Some(id) = child.child_by_field_name("name") {
                            add("export", raw(text, id), "", id);
                        }
                    }
                }
            } else if let Some(source) = field(text, n, "source")
                && n.named_child(0).is_some_and(|v| v.kind() == "string")
            {
                add("export", "*", source, n);
            } else if let Some(v) = n
                .child_by_field_name("value")
                .filter(|v| v.kind() == "identifier")
            {
                add("export", "default", raw(text, v), v);
            }
        }
        "export_specifier" => {
            if let Some(name) = field(text, n, "name") {
                let src = ancestors(n)
                    .find_map(|v| field(text, v, "source"))
                    .unwrap_or("");
                add(
                    "export",
                    field(text, n, "alias").unwrap_or(name),
                    format!("{name} {src}").trim(),
                    n,
                );
            }
        }
        "import_statement" if n.named_child(0).is_some_and(|v| v.kind() == "string") => {
            if let Some(source) = field(text, n, "source") {
                add("import", "*", source, n);
            }
        }
        "type_identifier"
            if n.parent().is_some_and(|v| {
                matches!(
                    v.kind(),
                    "type_annotation"
                        | "field_declaration"
                        | "parameter"
                        | "reference_type"
                        | "type_arguments"
                        | "function_item"
                        | "type"
                        | "generic_type"
                        | "array_type"
                )
            }) =>
        {
            if let Some(owner) = ancestors(n)
                .find_map(|v| field(text, v, "name").or_else(|| field(text, v, "pattern")))
            {
                add("uses-type", owner, raw(text, n), n);
            }
        }
        _ => {}
    }
}

// Index storage uses positional rows to avoid repeating field names on every
// edge. The public Relation and CLI JSON formats retain named fields.
pub(super) mod storage {
    use super::Relation;
    use serde::{Deserialize, Deserializer, Serializer};
    pub fn serialize<S: Serializer>(v: &[Relation], s: S) -> Result<S::Ok, S::Error> {
        s.collect_seq(
            v.iter()
                .map(|r| (&r.kind, &r.symbol, &r.detail, r.line, r.column)),
        )
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<Relation>, D::Error> {
        type Row = (String, String, String, usize, usize);
        let rows = Vec::<Row>::deserialize(d)?;
        Ok(rows
            .into_iter()
            .map(|(kind, symbol, detail, line, column)| Relation {
                kind,
                symbol,
                detail,
                line,
                column,
            })
            .collect())
    }
}
