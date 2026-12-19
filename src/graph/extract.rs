use super::*;
use crate::syntax::{ancestors, field, js_binds, raw, walk};
use std::collections::BTreeSet;
use tree_sitter::Node;

pub(super) fn coordinates(text: &str, n: Node) -> (usize, usize) {
    let point = n.start_position();
    (
        point.row + 1,
        1 + text[n.start_byte() - point.column..n.start_byte()]
            .chars()
            .count(),
    )
}
fn definition<'a>(m: &Module, text: &str, n: Node<'a>) -> Option<Node<'a>> {
    match n.kind() {
        "function_item"
        | "function_declaration"
        | "function_definition"
        | "method_definition"
        | "generator_function_declaration" => n.child_by_field_name("name"),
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
        "lambda"
            if n.parent().is_some_and(|a| {
                a.kind() == "assignment" && a.child_by_field_name("right") == Some(n)
            }) =>
        {
            n.parent()?
                .child_by_field_name("left")
                .filter(|id| id.kind() == "identifier")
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
            let (source, original) = m.imports.get(fun)?;
            let callback = value.child_by_field_name("arguments")?.named_child(0)?;
            if source == "react"
                && original == "useCallback"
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
fn class<'a>(text: &'a str, n: Node) -> Option<&'a str> {
    ancestors(n).find_map(|a| match a.kind() {
        "impl_item" => field(text, a, "type"),
        "trait_item" => field(text, a, "name"),
        "class_definition" | "class_declaration" => field(text, a, "name"),
        _ => None,
    })
}
pub(super) fn import(text: &str, n: Node) -> Option<(String, (String, String))> {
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

fn python_import(text: &str, n: Node) -> Option<(String, (String, String))> {
    let statement = n.parent()?;
    if statement.kind() == "import_statement" {
        let module = field(text, n, "name").unwrap_or(raw(text, n));
        return Some((
            field(text, n, "alias").unwrap_or(module).into(),
            (module.replace('.', "/"), "*".into()),
        ));
    }
    let module = field(text, statement, "module_name")?;
    let item = n;
    let name = field(text, item, "name").unwrap_or(raw(text, item));
    let dots = module.bytes().take_while(|&x| x == b'.').count();
    let path = module[dots..].replace('.', "/");
    let source = if dots == 0 {
        path
    } else {
        format!("./{}{path}", "../".repeat(dots - 1))
    };
    Some((
        field(text, item, "alias").unwrap_or(name).into(),
        (source, name.into()),
    ))
}

// Python binds imports throughout the enclosing function. A conditional,
// late or competing binding cannot establish a static destination.
#[derive(Default)]
struct LocalImports(HashMap<usize, HashMap<String, LocalImport>>);
struct LocalImport {
    end: usize,
    receiver: Receiver,
    replaced: Option<(usize, Receiver)>,
}
impl LocalImports {
    fn collect(path: &Path, text: &str, tree: Node) -> Self {
        let mut result = Self::default();
        if language(path) != Some("python") {
            return result;
        }
        walk(tree, |item| {
            // A for target is local throughout its function, including after the loop.
            if item.kind() == "for_statement"
                && let Some(left) = item.child_by_field_name("left")
                && let Some(scope) = ancestors(item)
                    .find(|s| matches!(s.kind(), "function_definition" | "class_definition"))
                && scope.kind() == "function_definition"
            {
                let names = result.0.entry(scope.id()).or_default();
                walk(left, |part| {
                    if part.kind() == "identifier"
                        && (part == left
                            || ancestors(part)
                                .take_while(|a| a.id() != item.id())
                                .all(|a| {
                                    matches!(
                                        a.kind(),
                                        "pattern_list"
                                            | "tuple_pattern"
                                            | "list_pattern"
                                            | "list_splat_pattern"
                                            | "parenthesized_expression"
                                    )
                                }))
                    {
                        names.insert(
                            raw(text, part).into(),
                            LocalImport {
                                end: 0,
                                receiver: Receiver::Unknown,
                                replaced: None,
                            },
                        );
                    }
                });
                return;
            }
            if item.kind() == "function_definition"
                && let Some(name) = field(text, item, "name")
                && let Some(scope) = ancestors(item)
                    .find(|n| matches!(n.kind(), "function_definition" | "class_definition"))
                && let Some(binding) = result
                    .0
                    .get_mut(&scope.id())
                    .and_then(|names| names.get_mut(name))
            {
                let receiver = if item.parent() == scope.child_by_field_name("body") {
                    Receiver::Local
                } else {
                    Receiver::Unknown
                };
                binding.replaced = Some((item.end_byte(), receiver));
                return;
            }
            let Some(stmt) = item
                .parent()
                .filter(|p| matches!(p.kind(), "import_from_statement" | "import_statement"))
            else {
                return;
            };
            if !matches!(item.kind(), "aliased_import" | "dotted_name")
                || stmt.child_by_field_name("module_name") == Some(item)
            {
                return;
            }
            let Some(scope) = ancestors(stmt)
                .find(|n| matches!(n.kind(), "function_definition" | "class_definition"))
            else {
                return;
            };
            if scope.kind() != "function_definition" {
                return;
            }
            let key = field(text, item, "alias")
                .unwrap_or_else(|| raw(text, item).split('.').next().unwrap_or(""));
            let receiver = if stmt.parent() == scope.child_by_field_name("body") {
                python_import(text, item).map_or(Receiver::Unknown, |(_, (src, name))| {
                    Receiver::Imported(src, name)
                })
            } else {
                Receiver::Unknown
            };
            result
                .0
                .entry(scope.id())
                .or_default()
                .entry(key.into())
                .and_modify(|binding| {
                    binding.receiver = Receiver::Unknown;
                    binding.replaced = None;
                })
                .or_insert(LocalImport {
                    end: stmt.end_byte(),
                    receiver,
                    replaced: None,
                });
        });
        result
    }
    fn rust_scope(&mut self, text: &str, scope: Node) {
        let mut cursor = scope.walk();
        for decl in scope
            .named_children(&mut cursor)
            .filter(|n| n.kind() == "use_declaration")
        {
            let Some(item) = decl.child_by_field_name("argument") else {
                continue;
            };
            rust_paths(text, item, |part, full| {
                let Some((src, name)) = full.rsplit_once("::") else {
                    return;
                };
                if name == "*" {
                    return;
                }
                let key = field(text, part, "alias").unwrap_or(name);
                // Relative external imports cannot establish a same-file destination.
                let receiver = if src == "crate"
                    || src.starts_with("crate::")
                    || src == "super"
                    || src.starts_with("super::")
                {
                    match rust_receiver(src, decl) {
                        Receiver::Named(path) => Receiver::Imported(path, name.into()),
                        _ => Receiver::Unknown,
                    }
                } else {
                    Receiver::Unknown
                };
                self.0
                    .entry(scope.id())
                    .or_default()
                    .entry(key.into())
                    .and_modify(|old| old.receiver = Receiver::Unknown)
                    .or_insert(LocalImport {
                        end: 0,
                        receiver,
                        replaced: None,
                    });
            });
        }
    }
    fn lookup(&self, call: Node, name: &str) -> Option<Receiver> {
        if self.0.is_empty() {
            return None;
        }
        ancestors(call)
            .take_while(|n| n.kind() != "mod_item")
            .find_map(|n| {
                let binding = self.0.get(&n.id())?.get(name)?;
                Some(
                    if let Some((end, receiver)) = &binding.replaced
                        && *end <= call.start_byte()
                    {
                        receiver.clone()
                    } else if binding.end <= call.start_byte() {
                        binding.receiver.clone()
                    } else {
                        Receiver::Unknown
                    },
                )
            })
    }
}

fn rust_use(m: &mut Module, text: &str, node: Node, public: bool) {
    rust_paths(text, node, |part, full| {
        if part.kind() == "use_wildcard" {
            m.globs.push(full);
            return;
        }
        if let Some((module, name)) = full.rsplit_once("::") {
            let key = field(text, part, "alias").unwrap_or(name).to_owned();
            let binding = (module.into(), name.into());
            if public {
                m.exports.insert(key.clone(), binding.clone());
            }
            let (line, column) = coordinates(text, part);
            m.relations.push(Relation {
                kind: if public { "export" } else { "import" }.into(),
                symbol: key.clone(),
                detail: full,
                line,
                column,
            });
            m.imports.insert(key, binding);
        }
    });
}
fn rust_paths(text: &str, node: Node, mut visit: impl FnMut(Node, String)) {
    // Reuse the path buffer across nested lists. Restore the parent prefix for siblings.
    let mut prefix = String::new();
    let mut pending = vec![(node, 0)];
    while let Some((node, len)) = pending.pop() {
        prefix.truncate(len);
        match node.kind() {
            "scoped_use_list" => {
                if let (Some(path), Some(list)) =
                    (field(text, node, "path"), node.child_by_field_name("list"))
                {
                    prefix.push_str(path);
                    prefix.push_str("::");
                    pending.push((list, prefix.len()));
                }
            }
            "use_list" => {
                let mut cursor = node.walk();
                let start = pending.len();
                pending.extend(
                    node.named_children(&mut cursor)
                        .map(|child| (child, prefix.len())),
                );
                pending[start..].reverse();
            }
            "use_wildcard" => {
                visit(node, format!("{prefix}{}", raw(text, node)));
            }
            "self" | "identifier" | "scoped_identifier" | "use_as_clause" => {
                let path = if node.kind() == "use_as_clause" {
                    field(text, node, "path").unwrap_or("")
                } else {
                    raw(text, node)
                };
                let full = if path == "self" && !prefix.is_empty() {
                    prefix.trim_end_matches("::").to_owned()
                } else {
                    format!("{prefix}{path}")
                };
                visit(node, full);
            }
            _ => {}
        }
    }
}
fn bindings(m: &mut Module, text: &str, n: Node) {
    if let Some((binding, source)) = import(text, n) {
        if language(&m.path) == Some("python") {
            // Repeated bindings with competing sources require server resolution.
            m.imports
                .entry(binding)
                .and_modify(|old| {
                    if *old != source {
                        *old = (String::new(), String::new());
                    }
                })
                .or_insert(source);
        } else {
            m.imports.insert(binding, source);
        }
    }
    match n.kind() {
        "mod_item"
            if n.parent().is_some_and(|p| p.kind() == "source_file")
                && n.child_by_field_name("body").is_none() =>
        {
            if let Some(name) = field(text, n, "name") {
                let custom =
                    std::iter::successors(n.prev_named_sibling(), |v| v.prev_named_sibling())
                        .take_while(|v| v.kind() == "attribute_item")
                        .any(|v| raw(text, v).contains("path"));
                if !custom {
                    m.children.push(name.into());
                }
            }
        }
        "use_declaration" if n.parent().is_some_and(|p| p.kind() == "source_file") => {
            if let Some(item) = n.child_by_field_name("argument") {
                rust_use(m, text, item, raw(text, n).starts_with("pub"));
            }
        }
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
        "class_definition" => {
            if let Some(owner) = field(text, n, "name")
                && let Some(bases) = n.child_by_field_name("superclasses")
                && bases.named_child_count() == 1
                && let Some(base) = bases.named_child(0).filter(|b| b.kind() == "identifier")
            {
                m.bases.insert(owner.into(), raw(text, base).into());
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

// super first exits any modules declared inside this source file.
fn rust_receiver(mut qualifier: &str, call: Node) -> Receiver {
    if qualifier == "Self" {
        return Receiver::This;
    }
    if qualifier == "super" || qualifier.starts_with("super::") {
        for _ in ancestors(call).filter(|a| a.kind() == "mod_item") {
            if qualifier == "super" {
                qualifier = "self";
            } else if let Some(rest) = qualifier.strip_prefix("super::") {
                qualifier = rest;
                if !rest.starts_with("super::") && rest != "super" {
                    return Receiver::Named(format!("self::{rest}"));
                }
            } else {
                return Receiver::Unknown;
            }
        }
    }
    Receiver::Named(qualifier.into())
}

// Spellings are hints only. Never store argument text or infer a runtime operation.
fn effect(module: &Module, text: &str, node: Node) -> Option<Effect> {
    use Effect::*;
    let callee = field(text, node, "function")?;
    let lang = language(&module.path)?;
    if lang == "python"
        && let Some(e) = python::effect(module, text, node, callee)
    {
        return Some(e);
    }
    Some(match (lang, callee) {
        ("rust", name) if name.ends_with(".write_all") || name.ends_with(".persist") => Write,
        ("rust", "std::fs::write" | "fs::write" | "std::fs::File::create" | "File::create")
        | ("typescript", "fs.writeFile" | "fs.writeFileSync" | "fs.promises.writeFile") => Write,
        (
            "rust",
            "std::fs::read" | "std::fs::read_to_string" | "fs::read" | "fs::read_to_string",
        )
        | ("typescript", "fs.readFile" | "fs.readFileSync" | "fs.promises.readFile") => Read,
        ("rust", "fs::remove_file" | "std::fs::remove_file")
        | ("typescript", "fs.unlink" | "fs.unlinkSync") => Delete,
        ("typescript", "child_process.exec" | "child_process.spawn")
        | ("rust", "Command::new" | "std::process::Command::new") => Process,
        ("typescript", "fetch" | "window.fetch" | "axios.get" | "axios.post")
        | ("rust", "reqwest::get") => Network,
        ("typescript", "emit" | "window.dispatchEvent") | ("rust", "app.emit" | "window.emit") => {
            Event
        }
        (
            "typescript",
            "localStorage.setItem" | "localStorage.removeItem" | "sessionStorage.setItem",
        ) => State,
        (
            "typescript" | "rust",
            "db.execute" | "cursor.execute" | "connection.execute" | "db.query",
        ) => Database,
        ("python", "open" | "io.open") => {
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
        }
        _ => return None,
    })
}

fn call_target<'a>(
    m: &Module,
    text: &str,
    n: Node<'a>,
    bindings: &mut BlockBindings<'a>,
) -> Option<(Node<'a>, Receiver, bool)> {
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
                rust_receiver(qualifier, n),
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
                } else if receiver == Some("super") {
                    Receiver::Super
                } else if let Some(obj) = receiver.filter(|s| {
                    m.imports.get(*s).is_some_and(|(src, v)| {
                        v == "*" || fun.kind() == "attribute" && !src.is_empty()
                    }) && !shadowed(m, text, n, s.split('.').next().unwrap_or(s), bindings)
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

// A type annotation such as Props<typeof Button> does not bind Button.
fn parameter_binds(text: &str, params: Node, name: &str) -> bool {
    if matches!(
        params.kind(),
        "formal_parameters" | "object_pattern" | "array_pattern"
    ) {
        return js_binds(text, params, name);
    }
    let binding = params.child_by_field_name("pattern").unwrap_or(params);
    raw(text, binding)
        .split(|c: char| !c.is_alphanumeric() && c != '_' && c != '$')
        .any(|word| word == name)
}

// Rust macro arguments are token trees. Collect candidate calls inside
// standard expression macros only. Opaque token streams remain LSP candidates.
fn macro_call(text: &str, id: Node) -> bool {
    if id.kind() != "identifier"
        || !id.parent().is_some_and(|p| p.kind() == "token_tree")
        || !id
            .next_sibling()
            .is_some_and(|next| next.kind() == "token_tree" && raw(text, next).starts_with('('))
        || id.prev_sibling().is_some_and(|prev| prev.kind() == "!")
    {
        return false;
    }
    for node in ancestors(id) {
        if node.kind() == "macro_invocation" {
            return matches!(
                field(text, node, "macro"),
                Some(
                    "assert"
                        | "assert_eq"
                        | "assert_ne"
                        | "debug_assert"
                        | "debug_assert_eq"
                        | "debug_assert_ne"
                        | "format"
                        | "format_args"
                        | "println"
                        | "eprintln"
                        | "vec"
                        | "matches"
                        | "write"
                        | "writeln"
                        | "panic"
                )
            );
        }
        if node.kind() != "token_tree"
            || node.prev_sibling().is_some_and(|p| {
                p.kind() == "!" && node.parent().is_some_and(|v| v.kind() == "token_tree")
            })
        {
            return false;
        }
    }
    false
}

// Keep candidate declarations per block. Whether a binding is visible still
// depends on the name and position of each individual call.
type BlockBindings<'tree> = HashMap<usize, Vec<Node<'tree>>>;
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
        let candidates = bindings.entry(a.id()).or_insert_with(|| {
            let mut cursor = a.walk();
            a.named_children(&mut cursor)
                .filter(|s| match s.kind() {
                    "expression_statement" => {
                        s.named_child(0).is_some_and(|v| v.kind() == "assignment")
                    }
                    "let_declaration" | "lexical_declaration" | "variable_declaration" => true,
                    _ => false,
                })
                .collect()
        });
        candidates.iter().copied().any(|s| {
            if s.kind() == "expression_statement"
                && s.named_child(0).is_some_and(|v| {
                    v.kind() == "assignment" && field(text, v, "left") == Some(name)
                })
            {
                return true;
            }
            if s.kind() == "let_declaration" {
                return s.end_byte() <= n.start_byte()
                    && s.child_by_field_name("pattern")
                        .is_some_and(|pat| parameter_binds(text, pat, name));
            }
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

// Match only top-level qualified patterns. Guards and nested patterns are
// not dispatchers for the outer enum.
fn variants(text: &str, pattern: Node, output: &mut Vec<String>) {
    let mut pending = vec![pattern];
    while let Some(pattern) = pending.pop() {
        match pattern.kind() {
            "match_pattern" => {
                if let Some(inner) = pattern.named_child(0) {
                    pending.push(inner);
                }
            }
            "or_pattern" => {
                let mut cursor = pattern.walk();
                let start = pending.len();
                pending.extend(pattern.named_children(&mut cursor));
                pending[start..].reverse();
            }
            "struct_pattern" | "tuple_struct_pattern" => {
                if let Some(ty) = pattern.child_by_field_name("type") {
                    pending.push(ty);
                }
            }
            "scoped_identifier" | "scoped_type_identifier" => {
                if let Some((owner, name)) = raw(text, pattern).split_once("::")
                    && !name.contains("::")
                {
                    output.push(format!("{owner}.{name}"));
                }
            }
            _ => {}
        }
    }
}
// Only keep syntax that clarifies a branch or fallible step. Never copy argument text.
fn rust_operation(text: &str, n: Node, name: &str) -> Option<Box<str>> {
    let parent = n.parent()?;
    let propagate = parent.kind() == "try_expression";
    let returns = parent.kind() == "return_expression";
    let guard = parent.child_by_field_name("condition") == Some(n);
    let chained = parent.kind() == "field_expression";
    let args = n.child_by_field_name("arguments")?;
    let count = args.named_child_count();
    let mut absent = None;
    if count <= 8 {
        let mut cursor = args.walk();
        for (i, arg) in args.named_children(&mut cursor).enumerate() {
            if arg.is_extra() {
                absent = None;
                break;
            }
            if arg.kind() == "identifier" && raw(text, arg) == "None" {
                *absent.get_or_insert(0u8) |= 1 << i;
            }
        }
    }
    if !(propagate || returns || guard || chained || absent.is_some()) || name.len() > 48 {
        return None;
    }
    let fun = n.child_by_field_name("function")?;
    let mut label = String::new();
    if returns {
        label.push_str("return ");
    } else if guard && parent.kind() == "if_expression" {
        label.push_str("if ");
    }
    let (field, separator) = match fun.kind() {
        "scoped_identifier" => ("path", "::"),
        _ => ("value", "."),
    };
    if let Some(owner) = fun.child_by_field_name(field)
        && matches!(owner.kind(), "identifier" | "self" | "type_identifier")
        && owner.byte_range().len() <= 32
    {
        label.push_str(raw(text, owner));
        label.push_str(separator);
    }
    label.push_str(name);
    if let Some(mask) = absent {
        label.push('(');
        for i in 0..count {
            if i > 0 {
                label.push(',');
            }
            label.push_str(if mask & (1 << i) == 0 { "_" } else { "None" });
        }
        label.push(')');
    }
    if propagate {
        label.push('?');
    }
    (label != name).then(|| label.into_boxed_str())
}

pub(crate) fn extract(
    path: &Path,
    text: &str,
    tree: Node,
    registrations: &BTreeSet<(usize, usize)>,
) -> Module {
    let mut module = Module {
        path: path.into(),
        functions: vec![],
        relations: vec![],
        imports: BTreeMap::new(),
        globs: vec![],
        children: vec![],
        exports: BTreeMap::new(),
        bases: BTreeMap::new(),
        python_mro: if language(path) == Some("python") {
            python::orders(text, tree)
        } else {
            BTreeMap::new()
        },
        swift_hashes: None,
        incomplete: tree.has_error(),
        indirect: vec![],
    };
    if language(path) == Some("swift") {
        swift::collect(&mut module, text, tree);
        return module;
    }
    let python = (language(path) == Some("python")).then(|| python::Bindings::collect(text, tree));
    let mut local_imports = LocalImports::collect(path, text, tree);
    let file_test = crate::is_test_file(path);
    let rust = language(path) == Some("rust");
    let mut scopes: HashMap<usize, usize> = HashMap::new();
    let mut arms = HashMap::new();
    let mut block_bindings = BlockBindings::new();
    let mut handled = BTreeSet::new();
    let mut indirect = BTreeSet::new();
    walk(tree, |n| {
        if rust
            && n.kind() == "declaration_list"
            && n.parent().is_some_and(|p| p.kind() == "mod_item")
        {
            local_imports.rust_scope(text, n);
        }
        bindings(&mut module, text, n);
        relations::record(&mut module, text, n);
        if n.kind() == "match_arm"
            && let Some(pattern) = n.child_by_field_name("pattern")
            && let Some(value) = n.child_by_field_name("value")
            && let Some(from) = ancestors(n).find_map(|a| scopes.get(&a.id()).copied())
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
        if python.is_some()
            && let Some(mark) = python::landmark(text, n)
            && let Some(scope) = ancestors(n).find(|a| {
                matches!(
                    a.kind(),
                    "function_definition" | "class_definition" | "lambda"
                )
            })
            && let Some(&i) = scopes.get(&scope.id())
        {
            module.functions[i].flow.push(mark);
        }
        let qualified_callback = n.kind() == "identifier"
            && n.parent().is_some_and(|p| {
                p.kind() == "scoped_identifier"
                    && p.child_by_field_name("name") == Some(n)
                    && p.parent().is_some_and(|a| a.kind() == "arguments")
            });
        let lambda_body = python.is_some()
            && n.kind() == "call"
            && ancestors(n)
                .take_while(|a| a.kind() != "function_definition" && !scopes.contains_key(&a.id()))
                .any(|a| {
                    a.kind() == "lambda"
                        && a.child_by_field_name("body")
                            .is_some_and(|b| b.byte_range().contains(&n.start_byte()))
                });
        let py_callback = python.is_some()
            && match n.kind() {
                "identifier" => n.parent().is_some_and(|p| {
                    p.kind() == "argument_list"
                        && p.parent().is_some_and(|call| call.kind() == "call")
                        || p.kind() == "keyword_argument"
                            && p.child_by_field_name("value") == Some(n)
                }),
                "call" => lambda_body,
                _ => false,
            };
        let callback = py_callback
            || qualified_callback
            || n.kind() == "identifier"
                && n.parent()
                    .is_some_and(|p| matches!(p.kind(), "arguments" | "jsx_expression"))
                && matches!(language(path), Some("rust" | "typescript"));
        let in_macro = macro_call(text, n);
        let qualified_macro = in_macro
            && n.prev_sibling()
                .is_some_and(|p| matches!(p.kind(), "." | "::"));
        let parent = if in_macro
            || matches!(
                n.kind(),
                "call_expression" | "call" | "jsx_opening_element" | "jsx_self_closing_element"
            )
            || definition(&module, text, n).is_some()
            || callback
        {
            ancestors(n).find_map(|a| scopes.get(&a.id()).copied())
        } else {
            None
        };
        if let Some(id) = definition(&module, text, n) {
            let (line, col) = coordinates(text, id);
            let owner = parent
                .map(|i: usize| module.functions[i].label())
                .unwrap_or_else(|| class(text, n).unwrap_or("").into());
            let test = file_test
                || (language(path) == Some("rust")
                    && std::iter::once(n)
                        .chain(ancestors(n))
                        .any(|item| crate::syntax::rust_test_item(text, item)));
            let scope = n
                .child_by_field_name("value")
                .filter(|v| v.kind() == "call_expression")
                .and_then(|v| v.child_by_field_name("arguments")?.named_child(0))
                .unwrap_or(n);
            scopes.insert(scope.id(), module.functions.len());
            handled.insert(id.id());
            module.functions.push(Function {
                name: raw(text, id).into(),
                owner,
                line,
                col,
                end: n.end_position().row + 1,
                test,
                parent,
                flow: vec![],
                invokes_first: python.is_some() && python::invokes_first(text, n),
                calls: vec![],
            });
        }
        if let Some((id, mut receiver, render)) = call_target(&module, text, n, &mut block_bindings)
            .or_else(|| {
                (callback && n.kind() == "identifier" || in_macro).then_some((
                    n,
                    Receiver::Local,
                    false,
                ))
            })
            && let Some(from) = parent
        {
            let name = raw(text, id);
            if let Some(found) = python.as_ref().and_then(|b| b.receiver(text, n)) {
                receiver = found;
            }
            if qualified_macro {
                receiver = Receiver::Unknown;
            }
            if qualified_callback {
                receiver = n
                    .parent()
                    .and_then(|p| field(text, p, "path"))
                    .map(|p| Receiver::Named(p.into()))
                    .unwrap_or(Receiver::Unknown);
            }
            if n.kind() == "call"
                && let Some(fun) = n.child_by_field_name("function")
                && let Some(obj) = field(text, fun, "object")
                && let Some(local) = local_imports.lookup(n, obj)
            {
                receiver = match local {
                    Receiver::Imported(src, key)
                        if key == "*" && !shadowed(&module, text, n, obj, &mut block_bindings) =>
                    {
                        Receiver::Imported(src, name.into())
                    }
                    _ => Receiver::Unknown,
                };
            }
            if receiver == Receiver::Local {
                if shadowed(&module, text, n, name, &mut block_bindings) {
                    receiver = Receiver::Unknown;
                } else if let Some(local) = local_imports.lookup(n, name) {
                    receiver = local;
                }
            }
            let (line, col) = coordinates(text, id);
            if !callback {
                handled.insert(id.id());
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
                effect(&module, text, n)
            };
            let via = if lambda_body && let Some(fun) = python::lambda_argument(n) {
                let pos = coordinates(text, fun);
                module.functions[from]
                    .calls
                    .iter()
                    .rposition(|c| (c.line, c.col) == pos && !c.callback)
                    .and_then(|i| u32::try_from(i).ok())
            } else {
                None
            };
            module.functions[from].calls.push(Call {
                via,
                immediate: false,
                file_mode: if python.is_some() && !callback {
                    python::file_mode(text, n, name)
                } else {
                    None
                },
                context_manager: python.is_some() && !callback && python::context_manager(n),
                operation: if rust && n.kind() == "call_expression" {
                    rust_operation(text, n, name)
                } else if python.is_some()
                    && !callback
                    && (effect.is_some()
                        || matches!(
                            name,
                            "append"
                                | "replace"
                                | "mkdir"
                                | "chmod"
                                | "flock"
                                | "unlink"
                                | "rmdir"
                                | "fsync"
                        ))
                    && let Some(fun) = n.child_by_field_name("function")
                    && let Some(obj) = fun.child_by_field_name("object")
                    && obj.kind() == "identifier"
                {
                    Some(format!("{}.{name}", raw(text, obj)).into())
                } else {
                    None
                },
                effect,
                name: name.into(),
                line,
                col,
                render,
                callback,
                lambda_body,
                receiver,
                to: None,
            });
        }
        if matches!(
            n.kind(),
            "identifier" | "field_identifier" | "property_identifier"
        ) && !handled.contains(&n.id())
            && (registrations.is_empty() || !registrations.contains(&coordinates(text, n)))
        {
            indirect.insert(raw(text, n).to_string());
        }
    });
    module.indirect = indirect.into_iter().collect();
    module
}
