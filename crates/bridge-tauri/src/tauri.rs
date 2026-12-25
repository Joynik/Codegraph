//! Static Tauri edges require evidence at all three sites. No global name joins.
use super::*;
use crate::language;
use crate::syntax::*;
use codegraph_script_bindings::js_binds;
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
};
use tree_sitter::Node;

fn literal(s: &str) -> Option<&str> {
    let quote = s.chars().next()?;
    if !matches!(quote, '\'' | '"' | '`') {
        return None;
    }
    let value = s.strip_prefix(quote)?.strip_suffix(quote)?;
    (!value.is_empty() && value.chars().all(|c| c == '_' || c.is_alphanumeric())).then_some(value)
}
fn frontend(file: &Path, text: &str, root: Node, out: &mut Vec<Fact>) {
    let mut imports = HashSet::new();
    let mut namespaces = HashSet::new();
    // A var in any nested block binds the entire nearest function.
    let mut hoisted = HashMap::<usize, Vec<Node>>::new();
    walk(root, |n| {
        let pattern = match n.kind() {
            "variable_declarator"
                if n.parent()
                    .is_some_and(|p| p.kind() == "variable_declaration") =>
            {
                n.child_by_field_name("name")
            }
            "for_in_statement" if field(text, n, "kind") == Some("var") => {
                n.child_by_field_name("left")
            }
            _ => None,
        };
        if let Some(pattern) = pattern
            && let Some(scope) = ancestors(n).find(|a| {
                matches!(
                    a.kind(),
                    "program"
                        | "method_definition"
                        | "function_expression"
                        | "function_declaration"
                        | "arrow_function"
                        | "generator_function"
                        | "generator_function_declaration"
                        | "class_static_block"
                )
            })
        {
            hoisted.entry(scope.id()).or_default().push(pattern);
        }
        if n.kind() == "namespace_import"
            && let Some(stmt) = ancestors(n).find(|s| s.kind() == "import_statement")
            && !raw(text, stmt).starts_with("import type ")
            && matches!(
                field(text, stmt, "source").map(|s| s.trim_matches(['"', '\''])),
                Some("@tauri-apps/api/core" | "@tauri-apps/api/tauri")
            )
            && let Some(id) = n.named_child(0)
        {
            namespaces.insert(raw(text, id));
        }
        if n.kind() != "import_specifier"
            || field(text, n, "name") != Some("invoke")
            || raw(text, n).starts_with("type ")
        {
            return;
        }
        if let Some(stmt) = ancestors(n).find(|s| s.kind() == "import_statement")
            && !raw(text, stmt).starts_with("import type ")
            && matches!(
                field(text, stmt, "source").map(|s| s.trim_matches(['"', '\''])),
                Some("@tauri-apps/api/core" | "@tauri-apps/api/tauri")
            )
        {
            imports.insert(field(text, n, "alias").unwrap_or("invoke"));
        }
    });
    routes(file, text, root, out, &hoisted);
    if imports.is_empty() && namespaces.is_empty() {
        return;
    }
    walk(root, |n| {
        if n.kind() != "call_expression" || n.has_error() {
            return;
        }
        let Some(mut function) = n.child_by_field_name("function") else {
            return;
        };
        // TSX can attach await to the function in a generic call.
        if function.kind() == "await_expression" {
            let Some(id) = function.named_child(0) else {
                return;
            };
            function = id;
        }
        let callee = raw(text, function);
        let callee = if imports.contains(callee) {
            callee
        } else if let Some(ns) = callee
            .strip_suffix(".invoke")
            .filter(|ns| namespaces.contains(ns))
        {
            ns
        } else {
            return;
        };
        let Some(args) = n.child_by_field_name("arguments") else {
            return;
        };
        let mut cursor = args.walk();
        let Some(arg) = args.named_children(&mut cursor).find(|c| !c.is_extra()) else {
            return;
        };
        let Some(name) = literal(raw(text, arg)) else {
            return;
        };
        let Some(caller) = unshadowed(text, n, callee, &hoisted) else {
            return;
        };
        out.push(Fact {
            mechanism: RULE.id,
            file_site: Site::at(file, text, function),
            name: name.into(),
            kind: Kind::Invoke(caller.into()),
        })
    });
}

fn unshadowed<'a>(
    text: &'a str,
    n: Node,
    callee: &str,
    hoisted: &HashMap<usize, Vec<Node>>,
) -> Option<&'a str> {
    let mut caller = None;
    for a in ancestors(n) {
        if hoisted
            .get(&a.id())
            .is_some_and(|patterns| patterns.iter().any(|&p| js_binds(text, p, callee)))
            || codegraph_script_bindings::loop_binding(text, a, callee)
            || (matches!(a.kind(), "function_expression" | "generator_function")
                && field(text, a, "name") == Some(callee))
        {
            return None;
        }
        // A local binding shadows the imported function throughout the block.
        if a.kind() == "statement_block" {
            let mut cursor = a.walk();
            for statement in a.named_children(&mut cursor) {
                if statement.kind() == "function_declaration"
                    && field(text, statement, "name") == Some(callee)
                {
                    return None;
                }
                if matches!(
                    statement.kind(),
                    "lexical_declaration" | "variable_declaration"
                ) {
                    let mut cursor = statement.walk();
                    if statement.named_children(&mut cursor).any(|v| {
                        v.child_by_field_name("name")
                            .is_some_and(|pat| js_binds(text, pat, callee))
                    }) {
                        return None;
                    }
                }
            }
        }
        if let Some(params) = a
            .child_by_field_name("parameters")
            .or_else(|| a.child_by_field_name("parameter"))
            && js_binds(text, params, callee)
        {
            return None;
        }
        if matches!(
            a.kind(),
            "function_declaration" | "method_definition" | "variable_declarator"
        ) {
            let binding = field(text, a, "name");
            if binding == Some(callee) {
                return None;
            }
            if a.kind() != "variable_declarator"
                || a.child_by_field_name("value")
                    .is_some_and(|v| matches!(v.kind(), "arrow_function" | "function_expression"))
            {
                caller = caller.or(binding);
            }
        }
    }
    Some(caller.unwrap_or("<module>"))
}
fn rust(file: &Path, text: &str, root: Node, out: &mut Vec<Fact>) {
    walk(root, |n| {
        if n.kind() == "function_item" {
            let Some(id) = n.child_by_field_name("name") else {
                return;
            };
            let mut prev = n.prev_named_sibling();
            while let Some(attr) = prev {
                prev = attr.prev_named_sibling();
                if attr.is_extra() {
                    continue;
                }
                if attr.kind() != "attribute_item" {
                    break;
                }
                let compact: String = raw(text, attr).split_whitespace().collect();
                let attr_name = compact
                    .trim_start_matches("#[")
                    .split(['(', ']'])
                    .next()
                    .unwrap_or_default()
                    .rsplit("::")
                    .next()
                    .unwrap_or_default();
                if attr_name.ends_with("_api") && !compact.contains("rename=") {
                    out.push(Fact {
                        mechanism: RULE.id,
                        file_site: Site::at(file, text, id),
                        name: raw(text, id).into(),
                        kind: Kind::Generated,
                    });
                    break;
                }
                if (compact == "#[tauri::command]" || compact.starts_with("#[tauri::command("))
                    && !compact.contains("rename=")
                {
                    out.push(Fact {
                        mechanism: RULE.id,
                        file_site: Site::at(file, text, id),
                        name: raw(text, id).into(),
                        kind: Kind::Command,
                    });
                    break;
                }
            }
        }
        if n.kind() != "macro_invocation"
            || !matches!(
                field(text, n, "macro"),
                Some("tauri::generate_handler" | "generate_handler")
            )
        {
            return;
        }
        let Some(call) = n
            .parent()
            .filter(|v| v.kind() == "arguments")
            .and_then(|v| v.parent())
        else {
            return;
        };
        if !field(text, call, "function").is_some_and(|s| s.ends_with(".invoke_handler")) {
            return;
        }
        let mut cursor = n.walk();
        let Some(tokens) = n
            .named_children(&mut cursor)
            .find(|v| v.kind() == "token_tree")
        else {
            return;
        };
        let mut cursor = tokens.walk();
        let mut module = Vec::new();
        let mut last = None;
        for part in tokens.children(&mut cursor) {
            match part.kind() {
                "identifier" | "crate" | "self" => {
                    module.push(raw(text, part));
                    last = Some(part);
                }
                "," | "]" | ")" | "}" => {
                    if let (Some(id), Some(name)) = (last.take(), module.pop()) {
                        out.push(Fact {
                            mechanism: RULE.id,
                            file_site: Site::at(file, text, id),
                            name: name.into(),
                            kind: Kind::Register(module.join("/")),
                        });
                    }
                    module.clear()
                }
                _ => {}
            }
        }
    });
}

pub(crate) fn extract(path: &Path, text: &str, root: Node, out: &mut Vec<Fact>) {
    match language(path) {
        Some("rust")
            if text.contains("_api")
                || text.contains("command")
                || text.contains("generate_handler") =>
        {
            rust(path, text, root, out)
        }
        Some("typescript") if text.contains("invoke") || text.contains("extraOptions") => {
            frontend(path, text, root, out)
        }
        Some("html")
            if text.contains("invoke")
                && matches!(
                    path.extension().and_then(|s| s.to_str()),
                    Some("svelte" | "vue")
                ) =>
        {
            walk(root, |n| {
                if n.kind() == "raw_text"
                    && n.parent().is_some_and(|p| p.kind() == "script_element")
                    && raw(text, n).contains("invoke")
                {
                    let start = out.len();
                    if let Ok(Some(t)) =
                        codegraph_parser::parse(Path::new("script.ts"), raw(text, n))
                    {
                        extract(Path::new("script.ts"), raw(text, n), t.root_node(), out);
                        for f in &mut out[start..] {
                            let v = &mut f.file_site;
                            v.file = path.to_owned();
                            if v.line == 1 {
                                let base = Site::at(path, text, n);
                                v.column += base.column - 1;
                                v.utf16_offset += base.utf16_offset;
                            }
                            v.line += n.start_position().row;
                        }
                    }
                }
            })
        }
        _ => {}
    }
}

fn routes(
    file: &Path,
    text: &str,
    root: Node,
    out: &mut Vec<Fact>,
    hoisted: &HashMap<usize, Vec<Node>>,
) {
    let mut senders = HashSet::new();
    let mut fields = Vec::new();
    let mut wrappers = HashMap::new();
    let mut commands = HashSet::new();
    let mut calls = Vec::new();
    let mut declarations = HashSet::new();
    let mut destructured = Vec::new();
    let mut emit = |n, name: &str, kind| {
        out.push(Fact {
            mechanism: RULE.id,
            file_site: Site::at(file, text, n),
            name: name.into(),
            kind,
        })
    };
    walk(root, |n| match n.kind() {
        "import_specifier"
            if field(text, n, "name") == Some("invoke") && !raw(text, n).starts_with("type ") =>
        {
            if let Some(stmt) = ancestors(n).find(|s| s.kind() == "import_statement")
                && !raw(text, stmt).starts_with("import type ")
                && matches!(
                    field(text, stmt, "source").map(|s| s.trim_matches(['"', '\''])),
                    Some("@tauri-apps/api/core" | "@tauri-apps/api/tauri")
                )
            {
                senders.insert(field(text, n, "alias").unwrap_or("invoke"));
            }
        }
        "public_field_definition" | "field_definition"
            if field(text, n, "name") == Some("invoke") =>
        {
            if let Some(v) = field(text, n, "value") {
                fields.push((n, v))
            }
        }
        "function_declaration" | "variable_declarator"
            if n.kind() == "function_declaration"
                || n.child_by_field_name("value").is_some_and(|v| {
                    matches!(v.kind(), "arrow_function" | "function_expression")
                }) =>
        {
            if let Some(name) = field(text, n, "name") {
                declarations.insert(name);
            }
        }
        "variable_declarator" => {
            if let (Some(k), Some(v)) = (field(text, n, "name"), field(text, n, "value")) {
                if v.ends_with(".command") {
                    commands.insert(k);
                }
                if v.ends_with(".backend")
                    && n.child_by_field_name("name").is_some_and(|p| {
                        p.kind() == "object_pattern" && js_binds(text, p, "invoke")
                    })
                {
                    destructured.push(n);
                }
            }
        }
        "pair" if field(text, n, "key") == Some("command") => {
            if let Some(parent) = n.parent().and_then(|p| p.parent())
                && field(text, parent, "key") == Some("extraOptions")
                && let Some(value) = n.child_by_field_name("value")
                && let Some(cmd) = literal(raw(text, value))
            {
                let caller = ancestors(parent)
                    .filter(|a| a.kind() == "pair")
                    .find_map(|a| field(text, a, "key"))
                    .unwrap_or("<module>");
                emit(value, cmd, Kind::Routed(caller.into(), "options".into()));
            }
        }
        "call_expression" if !n.has_error() => calls.push(n),
        _ => {}
    });
    for call in calls {
        let Some(fun) = call.child_by_field_name("function") else {
            continue;
        };
        let Some(arg) = call
            .child_by_field_name("arguments")
            .and_then(|a| a.named_children(&mut a.walk()).find(|n| !n.is_extra()))
        else {
            continue;
        };
        let fun = if fun.kind() == "await_expression" {
            fun.named_child(0).unwrap_or(fun)
        } else {
            fun
        };
        let callee = raw(text, fun);
        let direct = senders.contains(callee);
        if direct && unshadowed(text, call, callee, hoisted).is_none() {
            continue;
        }
        let via = callee == "backend.invoke"
            || callee.ends_with(".backend.invoke")
            || (callee == "invoke"
                && destructured.iter().any(|d| {
                    d.start_byte() < call.start_byte()
                        && ancestors(*d)
                            .find(|a| a.kind() == "statement_block")
                            .is_some_and(|b| ancestors(call).any(|a| a == b))
                }));
        let enclosing = ancestors(call).find(|a| {
            matches!(
                a.kind(),
                "function_declaration"
                    | "method_definition"
                    | "arrow_function"
                    | "function_expression"
            )
        });
        let caller = enclosing
            .and_then(|a| {
                field(text, a, "name").or_else(|| a.parent().and_then(|p| field(text, p, "name")))
            })
            .unwrap_or("<module>");
        let value = raw(text, arg);
        if let Some(cmd) = literal(value) {
            if direct {
                continue;
            }
            let route = if via {
                "invoke"
            } else if let Some(method) = callee.strip_prefix("this.") {
                method
            } else {
                callee
            };
            if via
                || declarations.contains(route) && unshadowed(text, call, route, hoisted).is_some()
                || callee.starts_with("this.") && !route.contains('.')
            {
                emit(fun, cmd, Kind::Routed(caller.into(), route.into()));
            }
        } else if via
            && (commands.contains(value) || value.ends_with(".command"))
            && text.contains("BaseQuery")
        {
            emit(fun, "options", Kind::Forward("invoke".into()));
        } else if (via || direct)
            && arg.kind() == "identifier"
            && caller != "<module>"
            && let Some(params) = enclosing.and_then(|a| a.child_by_field_name("parameters"))
            && params
                .named_child(0)
                .is_some_and(|p| js_binds(text, p, value))
        {
            wrappers.insert(caller, if direct { "" } else { "invoke" });
            emit(
                fun,
                caller,
                Kind::Forward(if direct {
                    String::new()
                } else {
                    "invoke".into()
                }),
            );
        }
    }
    for (node, v) in fields {
        if wrappers.get(v) == Some(&"") || senders.contains(v) {
            emit(node, "invoke", Kind::Forward(String::new()));
        }
    }
}
fn matches_module(file: &Path, module: &str) -> bool {
    let module = module.strip_prefix("crate/").unwrap_or(module);
    if matches!(module, "" | "self" | "crate") {
        return true;
    }
    let path = file.with_extension("");
    let path = if path.ends_with("mod") {
        path.parent().unwrap_or(&path)
    } else {
        &path
    };
    path.ends_with(module)
}
pub(crate) fn link(facts: &[&Fact], scopes: &std::collections::BTreeSet<PathBuf>) -> Vec<Edge> {
    let mut apps: HashMap<PathBuf, PathBuf> = scopes
        .iter()
        .map(|s| (s.join("src-tauri"), s.clone()))
        .collect();
    let mut configs = HashSet::new();
    let mut packages = HashMap::new();
    let mut by_name: HashMap<&str, Vec<&Fact>> = HashMap::new();
    for &f in facts {
        if let Kind::Package(deps) = &f.kind
            && let Some(dir) = f.file_site.file.parent()
        {
            packages.insert(dir, (f.name.as_str(), deps));
        } else if let Kind::Scope(ui) = &f.kind {
            let file = &f.file_site.file;
            let Some(dir) = file.parent() else { continue };
            if file.ends_with("Cargo.toml") {
                apps.entry(dir.to_owned()).or_insert_with(|| ui.clone());
            } else {
                configs.insert(dir);
                apps.insert(dir.to_owned(), ui.clone());
            }
        } else {
            by_name.entry(&f.name).or_default().push(f);
        }
    }
    // A library can depend on the desktop runtime without hosting an app.
    let mut handlers = HashSet::new();
    for f in facts.iter().filter(|f| matches!(f.kind, Kind::Register(_))) {
        if let Some(base) = f.file_site.file.ancestors().find(|p| apps.contains_key(*p)) {
            handlers.insert(base);
        }
    }
    apps.retain(|base, _| {
        handlers.contains(base.as_path())
            || base.ends_with("src-tauri")
            || configs.contains(base.as_path())
    });
    let mut roots: HashMap<&Path, usize> = HashMap::new();
    for ui in apps.values() {
        *roots.entry(ui).or_default() += 1;
    }
    let frontend = |f: &Fact| {
        f.file_site
            .file
            .ancestors()
            .find(|p| roots.contains_key(p))
            .filter(|p| roots[p] == 1)
            .map(Path::to_owned)
    };
    let backend = |f: &Fact| {
        f.file_site
            .file
            .ancestors()
            .find(|p| apps.contains_key(*p))
            .map(Path::to_owned)
    };
    let mut routes = HashSet::new();
    for &f in facts {
        if let Kind::Forward(source) = &f.kind
            && source.is_empty()
            && let Some(ui) = frontend(f)
        {
            routes.insert((
                ui,
                f.name.as_str(),
                (f.name != "invoke").then_some(f.file_site.file.as_path()),
            ));
        }
    }
    for &f in facts {
        if let Kind::Forward(source) = &f.kind
            && !source.is_empty()
            && let Some(ui) = frontend(f)
            && routes.contains(&(ui.clone(), source.as_str(), None))
        {
            routes.insert((
                ui,
                f.name.as_str(),
                (f.name != "options").then_some(f.file_site.file.as_path()),
            ));
        }
    }
    let mut edges = Vec::new();
    for reg in facts {
        let Kind::Register(module) = &reg.kind else {
            continue;
        };
        let Some(base) = backend(reg) else { continue };
        let ui = &apps[&base];
        let group = &by_name[reg.name.as_str()];
        let generated = module
            .strip_suffix(&format!("tauri_{}", reg.name))
            .filter(|m| m.is_empty() || m.ends_with('/'));
        let mut commands = group.iter().filter(|f| {
            let file = &f.file_site.file;
            let Some(path) = (match f.kind {
                Kind::Command => Some(module.as_str()),
                Kind::Generated => generated.map(|m| m.trim_end_matches('/')),
                _ => None,
            }) else {
                return false;
            };
            if let Some(owner) = backend(f) {
                return owner == base && matches_module(file, path);
            }
            let package = file.ancestors().find_map(|p| packages.get(p));
            if let Some((_, deps)) = packages.get(base.as_path()) {
                let Some((name, _)) = package else {
                    return false;
                };
                if !deps.iter().any(|dep| dep == name) {
                    return false;
                }
                let local = path
                    .strip_prefix(name)
                    .and_then(|p| p.strip_prefix('/'))
                    .unwrap_or(path);
                return matches_module(file, local);
            }
            generated.is_some() && apps.len() == 1 && matches_module(file, path)
        });
        let (Some(command), None) = (commands.next(), commands.next()) else {
            continue;
        };
        for call in group {
            let caller = match &call.kind {
                Kind::Invoke(c) => c,
                Kind::Routed(c, r)
                    if routes.contains(&(
                        ui.clone(),
                        r.as_str(),
                        Some(call.file_site.file.as_path()),
                    )) || routes.contains(&(ui.clone(), r.as_str(), None)) =>
                {
                    c
                }
                _ => continue,
            };
            if frontend(call).as_ref() == Some(ui) {
                edges.push(Edge {
                    frontend: call.file_site.clone(),
                    caller: caller.clone(),
                    command: reg.name.clone(),
                    backend: command.file_site.clone(),
                    registration: reg.file_site.clone(),
                });
            }
        }
    }
    edges.sort_unstable();
    edges.dedup();
    edges
}
pub const RULE: Rule = Rule {
    id: 1,
    version: 4,
    languages: &["rust", "typescript", "html"],
    extensions: &[
        "svelte", "vue", "rs", "js", "jsx", "ts", "tsx", "mjs", "cjs", "mts", "cts",
    ],
    extract,
    link,
};

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn tsx_nested_generic_call() {
        let mut facts = vec![];
        let source = r#"import { invoke } from "@tauri-apps/api/core";
function Preview({id}: { id:string }) {
 useEffect(() => { async function load() {
   try { const text=await invoke<string>("preview", {id}); } catch (error) {}
 } void load() }, [id]);
 return <div/>;
}"#;
        let path = Path::new("ui.tsx");
        let tree = codegraph_parser::parse(path, source).unwrap().unwrap();
        extract(path, source, tree.root_node(), &mut facts);
        assert_eq!(facts.len(), 1);
        assert_eq!(facts[0].name, "preview");
    }
}
#[test]
fn forwards_generic_transport() {
    let path = Path::new("ui.ts");
    let src = r#"import {invoke as send} from '@tauri-apps/api/core';
class Transport { invoke = relay; }
async function relay<T>(key:string, data:object){return await send<T>(key,data);}"#;
    let tree = codegraph_parser::parse(path, src).unwrap().unwrap();
    let mut facts = vec![];
    extract(path, src, tree.root_node(), &mut facts);
    assert!(
        facts
            .iter()
            .any(|f| f.name == "invoke" && matches!(&f.kind,Kind::Forward(s) if s.is_empty())),
        "{:?} {}",
        facts.iter().map(|f| &f.name).collect::<Vec<_>>(),
        tree.root_node().to_sexp()
    );
}
