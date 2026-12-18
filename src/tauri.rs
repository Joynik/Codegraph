//! Static Tauri edges require evidence at all three sites. No global name joins.
use crate::language;
use crate::syntax::*;
use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
};
use tree_sitter::Node;

#[derive(Serialize, Deserialize, Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub struct Site {
    pub file: PathBuf,
    pub line: usize,
    pub column: usize,
    pub utf16_offset: usize,
}
impl Site {
    fn at(file: &Path, text: &str, node: Node) -> Self {
        let start = node.start_position();
        Self {
            file: file.to_owned(),
            line: start.row + 1,
            utf16_offset: text[node.start_byte() - start.column..node.start_byte()]
                .encode_utf16()
                .count(),
            column: text[node.start_byte() - start.column..node.start_byte()]
                .chars()
                .count()
                + 1,
        }
    }
    pub fn location(&self) -> String {
        format!("{}:{}:{}", self.file.display(), self.line, self.column)
    }
}

#[derive(Serialize, Deserialize, Clone)]
enum Kind {
    Invoke(String),
    Command,
    Register(String),
}
#[derive(Serialize, Deserialize, Clone)]
pub(crate) struct Fact {
    pub file_site: Site,
    name: String,
    kind: Kind,
}

impl Fact {
    pub(crate) fn registration(&self) -> Option<&str> {
        matches!(self.kind, Kind::Register(_)).then_some(&self.name)
    }
}

#[derive(Serialize, Deserialize, Ord, PartialOrd, Eq, PartialEq)]
pub struct Edge {
    pub frontend: Site,
    pub caller: String,
    pub command: String,
    pub backend: Site,
    pub registration: Site,
}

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
    walk(root, |n| {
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
    if imports.is_empty() {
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
        if !imports.contains(callee) {
            return;
        }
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
        let mut caller = None;
        for a in ancestors(n) {
            // A local binding shadows the imported function throughout the block.
            if a.kind() == "statement_block" {
                let mut cursor = a.walk();
                for statement in a.named_children(&mut cursor) {
                    if statement.kind() == "function_declaration"
                        && field(text, statement, "name") == Some(callee)
                    {
                        return;
                    }
                    if matches!(
                        statement.kind(),
                        "lexical_declaration" | "variable_declaration"
                    ) {
                        let mut cursor = statement.walk();
                        if statement
                            .named_children(&mut cursor)
                            .any(|v| field(text, v, "name") == Some(callee))
                        {
                            return;
                        }
                    }
                }
            }
            if let Some(params) = a
                .child_by_field_name("parameters")
                .or_else(|| a.child_by_field_name("parameter"))
                && raw(text, params)
                    .split(|c: char| !c.is_alphanumeric() && c != '_' && c != '$')
                    .any(|s| s == callee)
            {
                return;
            }
            if matches!(
                a.kind(),
                "function_declaration" | "method_definition" | "variable_declarator"
            ) {
                let binding = field(text, a, "name");
                if binding == Some(callee) {
                    return;
                }
                if a.kind() != "variable_declarator"
                    || a.child_by_field_name("value").is_some_and(|v| {
                        matches!(v.kind(), "arrow_function" | "function_expression")
                    })
                {
                    caller = caller.or(binding);
                }
            }
        }
        out.push(Fact {
            file_site: Site::at(file, text, function),
            name: name.into(),
            kind: Kind::Invoke(caller.unwrap_or("<module>").into()),
        })
    });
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
                if (compact == "#[tauri::command]" || compact.starts_with("#[tauri::command("))
                    && !compact.contains("rename=")
                {
                    out.push(Fact {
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
        Some("rust") if text.contains("command") || text.contains("generate_handler") => {
            rust(path, text, root, out)
        }
        Some("typescript") if text.contains("@tauri-apps/api/") && text.contains("invoke") => {
            frontend(path, text, root, out)
        }
        _ => {}
    }
}

fn app(file: &Path) -> Option<&Path> {
    file.ancestors()
        .find(|p| p.ends_with("src-tauri"))?
        .parent()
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
pub(crate) fn link(facts: &[Fact]) -> Vec<Edge> {
    let mut edges = Vec::new();
    let scopes: HashSet<_> = facts
        .iter()
        .filter_map(|f| app(&f.file_site.file))
        .collect();
    for reg in facts {
        let Kind::Register(module) = &reg.kind else {
            continue;
        };
        let Some(scope) = app(&reg.file_site.file) else {
            continue;
        };
        let mut commands = facts.iter().filter(|f| {
            matches!(f.kind, Kind::Command)
                && f.name == reg.name
                && app(&f.file_site.file) == Some(scope)
                && matches_module(&f.file_site.file, module)
        });
        let (Some(command), None) = (commands.next(), commands.next()) else {
            continue;
        };
        for call in facts {
            if let Kind::Invoke(caller) = &call.kind
                && call.name == reg.name
                && call.file_site.file.ancestors().find(|p| scopes.contains(p)) == Some(scope)
            {
                edges.push(Edge {
                    frontend: call.file_site.clone(),
                    caller: caller.clone(),
                    command: reg.name.clone(),
                    backend: command.file_site.clone(),
                    registration: reg.file_site.clone(),
                })
            }
        }
    }
    edges.sort_unstable();
    edges.dedup();
    edges
}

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
        let tree = parse(path, source).unwrap().unwrap();
        extract(path, source, tree.root_node(), &mut facts);
        assert_eq!(facts.len(), 1);
        assert_eq!(facts[0].name, "preview");
    }
}
