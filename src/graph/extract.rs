use super::*;
use crate::syntax::{ancestors, field, raw, walk};
use std::collections::BTreeSet;
use tree_sitter::Node;

fn coordinates(text: &str, n: Node) -> (usize, usize) {
    let point = n.start_position();
    (
        point.row + 1,
        1 + text[n.start_byte() - point.column..n.start_byte()]
            .chars()
            .count(),
    )
}
fn definition(n: Node) -> Option<Node> {
    match n.kind() {
        "function_item"
        | "function_declaration"
        | "function_definition"
        | "method_definition"
        | "generator_function_declaration" => n.child_by_field_name("name"),
        "variable_declarator"
            if n.child_by_field_name("value")
                .is_some_and(|v| matches!(v.kind(), "arrow_function" | "function_expression")) =>
        {
            n.child_by_field_name("name")
        }
        _ => None,
    }
}
fn class<'a>(text: &'a str, n: Node) -> Option<&'a str> {
    ancestors(n).find_map(|a| match a.kind() {
        "impl_item" => field(text, a, "type"),
        "class_definition" | "class_declaration" => field(text, a, "name"),
        _ => None,
    })
}
fn import(text: &str, n: Node) -> Option<(String, (String, String))> {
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
        "use_declaration" if n.parent()?.kind() == "source_file" => {
            let item = n.child_by_field_name("argument")?;
            let full = field(text, item, "path")
                .filter(|_| item.kind() == "use_as_clause")
                .unwrap_or(raw(text, item));
            if full.contains(['{', '*']) {
                return None;
            }
            let (module, item_name) = full.rsplit_once("::")?;
            Some((
                field(text, item, "alias").unwrap_or(item_name).into(),
                (module.into(), item_name.into()),
            ))
        }
        "import_from_statement" if n.parent()?.kind() == "module" => {
            let module = field(text, n, "module_name")?;
            let item = n.child_by_field_name("name")?;
            let name = field(text, item, "name").unwrap_or(raw(text, item));
            let rel = if module.starts_with('.') {
                module.to_string()
            } else {
                format!(".{module}")
            };
            let dots = rel.bytes().take_while(|&x| x == b'.').count();
            let source = format!(
                "./{}{}",
                "../".repeat(dots - 1),
                rel[dots..].replace('.', "/")
            );
            Some((
                field(text, item, "alias").unwrap_or(name).into(),
                (source, name.into()),
            ))
        }
        _ => None,
    }
}

fn call_target<'a>(text: &str, n: Node<'a>) -> Option<(Node<'a>, Receiver, bool)> {
    let render = matches!(n.kind(), "jsx_opening_element" | "jsx_self_closing_element");
    let mut fun = if render {
        n.child_by_field_name("name")?
    } else if matches!(n.kind(), "call_expression" | "call") {
        n.child_by_field_name("function")?
    } else {
        return None;
    };
    while matches!(
        fun.kind(),
        "await_expression" | "parenthesized_expression" | "generic_function"
    ) {
        fun = fun.named_child(0)?
    }
    if render && !raw(text, fun).starts_with(char::is_uppercase) {
        return None;
    }
    let (id, receiver) = match fun.kind() {
        "identifier" => (fun, Receiver::Local),
        "scoped_identifier" => {
            let qualifier = field(text, fun, "path")?;
            (
                fun.child_by_field_name("name")?,
                if qualifier == "Self" {
                    Receiver::This
                } else {
                    Receiver::Named(qualifier.into())
                },
            )
        }
        "member_expression" | "field_expression" | "attribute" => {
            let id = ["property", "field", "attribute"]
                .into_iter()
                .find_map(|key| fun.child_by_field_name(key))?;
            let receiver = field(text, fun, "object").or_else(|| field(text, fun, "value"));
            (
                id,
                if matches!(receiver, Some("self" | "this")) {
                    Receiver::This
                } else {
                    Receiver::Unknown
                },
            )
        }
        _ => return None,
    };
    Some((id, receiver, render))
}

fn shadowed(text: &str, n: Node, name: &str) -> bool {
    ancestors(n).any(|a| {
        if let Some(params) = a
            .child_by_field_name("parameters")
            .or_else(|| a.child_by_field_name("parameter"))
            && raw(text, params)
                .split(|c: char| !c.is_alphanumeric() && c != '_' && c != '$')
                .any(|s| s == name)
        {
            return true;
        }
        if !matches!(a.kind(), "block" | "statement_block") {
            return false;
        }
        let mut cursor = a.walk();
        a.named_children(&mut cursor).any(|s| {
            if s.kind() == "expression_statement"
                && s.named_child(0).is_some_and(|v| {
                    v.kind() == "assignment" && field(text, v, "left") == Some(name)
                })
            {
                return true;
            }
            if s.kind() == "let_declaration" {
                return field(text, s, "pattern") == Some(name);
            }
            if !matches!(s.kind(), "lexical_declaration" | "variable_declaration") {
                return false;
            }
            let mut cursor = s.walk();
            s.named_children(&mut cursor)
                .any(|v| field(text, v, "name") == Some(name) && definition(v).is_none())
        })
    })
}

pub(crate) fn extract(path: &Path, text: &str, tree: Node) -> Module {
    let mut module = Module {
        path: path.into(),
        functions: vec![],
        imports: BTreeMap::new(),
        incomplete: tree.has_error(),
        indirect: vec![],
    };
    let file_test = path
        .iter()
        .any(|part| matches!(part.to_str(), Some("tests" | "tests.rs" | "__tests__")))
        || path.file_name().is_some_and(|v| {
            let s = v.to_string_lossy();
            s.starts_with("test_") || s.contains(".test.") || s.contains(".spec.")
        });
    let mut scopes = HashMap::new();
    let mut handled = BTreeSet::new();
    let mut indirect = BTreeSet::new();
    walk(tree, |n| {
        if let Some((binding, source)) = import(text, n) {
            module.imports.insert(binding, source);
        }
        let parent = if matches!(
            n.kind(),
            "call_expression" | "call" | "jsx_opening_element" | "jsx_self_closing_element"
        ) || definition(n).is_some()
        {
            ancestors(n).find_map(|a| scopes.get(&a.id()).copied())
        } else {
            None
        };
        if let Some(id) = definition(n) {
            let (line, col) = coordinates(text, id);
            let owner = parent
                .map(|i: usize| module.functions[i].label())
                .unwrap_or_else(|| class(text, n).unwrap_or("").into());
            let test = file_test
                || ancestors(n)
                    .any(|a| a.kind() == "mod_item" && field(text, a, "name") == Some("tests"))
                || n.prev_named_sibling()
                    .is_some_and(|a| a.kind() == "attribute_item" && raw(text, a).contains("test"));
            scopes.insert(n.id(), module.functions.len());
            handled.insert(id.id());
            module.functions.push(Function {
                name: raw(text, id).into(),
                owner,
                line,
                col,
                end: n.end_position().row + 1,
                test,
                parent,
                calls: vec![],
            });
        }
        if let Some((id, mut receiver, render)) = call_target(text, n)
            && let Some(from) = parent
        {
            let name = raw(text, id);
            if receiver == Receiver::Local && shadowed(text, n, name) {
                receiver = Receiver::Unknown
            }
            let (line, col) = coordinates(text, id);
            handled.insert(id.id());
            module.functions[from].calls.push(Call {
                name: name.into(),
                line,
                col,
                render,
                receiver,
                to: None,
            });
        }
        if matches!(
            n.kind(),
            "identifier" | "field_identifier" | "property_identifier"
        ) && !handled.contains(&n.id())
        {
            indirect.insert(raw(text, n).to_string());
        }
    });
    module.indirect = indirect.into_iter().collect();
    module
}
