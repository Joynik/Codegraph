//! Structural evidence and local syntax rules for the shared frontend walk.
use codegraph_core::graph::{Effect, Module, Relation};
use codegraph_syntax::{ancestors, coordinates, field, raw};
use tree_sitter::Node;
pub fn definition<'a>(m: &Module, text: &str, n: Node<'a>) -> Option<Node<'a>> {
    match n.kind() {
        "function_expression" | "arrow_function" | "generator_function" => {
            let parent = n.parent()?;
            let (assignment, key) = match parent.kind() {
                "assignment_expression" => (parent, None),
                "pair" if parent.child_by_field_name("value") == Some(n) => {
                    let object = parent.parent()?;
                    (object.parent()?, Some(parent.child_by_field_name("key")?))
                }
                _ => return None,
            };
            if assignment.kind() != "assignment_expression" {
                return None;
            }
            let left = assignment.child_by_field_name("left")?;
            let property = left.child_by_field_name("property")?;
            match (field(text, left, "object")?, raw(text, property), key) {
                ("module", "exports", Some(k)) if k.kind() == "property_identifier" => Some(k),
                ("module", "exports", None) => n.child_by_field_name("name").or(Some(property)),
                ("exports" | "module.exports", _, None) => Some(property),
                _ => None,
            }
        }
        "variable_declarator" | "public_field_definition" | "field_definition"
            if n.child_by_field_name("value")
                .is_some_and(|v| matches!(v.kind(), "arrow_function" | "function_expression")) =>
        {
            n.child_by_field_name("name")
                .or_else(|| n.child_by_field_name("property"))
        }
        "variable_declarator" => {
            let value = n.child_by_field_name("value")?;
            let fun = field(text, value, "function")?;
            let original = crate::react(&m.imports, fun)?;
            let callback = value.child_by_field_name("arguments")?.named_child(0)?;
            if (original == "useCallback"
                || original == "useMemo"
                    && callback
                        .child_by_field_name("body")
                        .is_some_and(|b| b.kind() == "arrow_function"))
                && matches!(callback.kind(), "arrow_function" | "function_expression")
            {
                n.child_by_field_name("name")
            } else {
                None
            }
        }
        _ => None,
    }
}
pub fn import(text: &str, n: Node) -> Option<(String, (String, String))> {
    match n.kind() {
        "import_specifier" => {
            let stmt = ancestors(n).find(|a| a.kind() == "import_statement")?;
            let src = field(text, stmt, "source")?.trim_matches(['\'', '"']);
            let name = field(text, n, "name")?;
            Some((
                field(text, n, "alias").unwrap_or(name).into(),
                (src.into(), name.into()),
            ))
        }
        "namespace_import" | "import_clause" => {
            let stmt = ancestors(n).find(|a| a.kind() == "import_statement")?;
            let src = field(text, stmt, "source")?.trim_matches(['\'', '"']);
            let id = n.named_child(0)?;
            if id.kind() != "identifier" {
                return None;
            }
            let name = if n.kind() == "namespace_import" {
                "*"
            } else {
                "default"
            };
            Some((raw(text, id).into(), (src.into(), name.into())))
        }
        _ => None,
    }
}

pub fn observe(m: &mut Module, text: &str, n: Node) {
    if let Some((binding, source)) = import(text, n) {
        m.imports.insert(binding, source);
    }
    match n.kind() {
        "export_specifier" => {
            if let Some(stmt) = ancestors(n).find(|a| a.kind() == "export_statement")
                && let Some(name) = field(text, n, "name")
            {
                let source = field(text, stmt, "source")
                    .unwrap_or("")
                    .trim_matches(['\'', '"']);
                m.exports.insert(
                    field(text, n, "alias").unwrap_or(name).into(),
                    (source.into(), name.into()),
                );
            }
        }
        "export_statement" if raw(text, n).starts_with("export default ") => {
            if let Some(name) = n
                .child_by_field_name("declaration")
                .and_then(|d| field(text, d, "name"))
                .or_else(|| field(text, n, "value"))
            {
                m.exports
                    .insert("default".into(), (String::new(), name.into()));
            }
        }
        "extends_clause" => {
            if let Some(owner) = ancestors(n)
                .find(|a| a.kind() == "class_declaration")
                .and_then(|c| field(text, c, "name"))
                && let Some(base) = n.named_child(0).filter(|c| c.kind() == "identifier")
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
    match n.kind() {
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
        _ => {}
    }
}
pub fn effect(callee: &str) -> Option<Effect> {
    use Effect::*;
    Some(match callee {
        "fs.writeFile" | "fs.writeFileSync" | "fs.promises.writeFile" => Write,
        "fs.readFile" | "fs.readFileSync" | "fs.promises.readFile" => Read,
        "fs.unlink" | "fs.unlinkSync" => Delete,
        "child_process.exec" | "child_process.spawn" => Process,
        "fetch" | "window.fetch" | "axios.get" | "axios.post" => Network,
        "emit" | "window.dispatchEvent" => Event,
        "localStorage.setItem" | "localStorage.removeItem" | "sessionStorage.setItem" => State,
        "db.execute" | "cursor.execute" | "connection.execute" | "db.query" => Database,
        _ => return None,
    })
}
