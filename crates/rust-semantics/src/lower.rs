pub mod commands;
use codegraph_api::{Receiver, Relation};
use codegraph_core::graph::Module;
pub use codegraph_rust_syntax::{conditions, infer, macros};
use codegraph_syntax::{
    BlockBindings, ancestors,
    bindings::{LocalImport, LocalImports},
    coordinates, field, parameter_binds, raw,
};
use std::collections::BTreeMap;
use tree_sitter::Node;
pub fn module_declaration(m: &mut Module, text: &str, node: Node, name: &str) {
    for attr in std::iter::successors(node.prev_named_sibling(), |v| v.prev_named_sibling())
        .take_while(|v| v.kind() == "attribute_item")
    {
        let value = raw(text, attr);
        if !value.contains("path") {
            continue;
        }
        let Some((key, path)) = value
            .trim_start_matches("#[")
            .trim_end_matches(']')
            .split_once('=')
        else {
            return;
        };
        if key.trim() != "path" {
            return;
        }
        let Ok(path) = serde_json::from_str::<String>(path.trim()) else {
            return;
        };
        m.child_paths.insert(name.into(), path.into());
    }
    m.children.push(name.into());
}
type Imports = BTreeMap<String, (String, String)>;
pub fn namespace_imports(text: &str, body: Node) -> (Imports, Vec<String>) {
    let mut imports = Imports::new();
    let mut globs = Vec::new();
    let mut cursor = body.walk();
    for decl in body
        .named_children(&mut cursor)
        .filter(|n| n.kind() == "use_declaration")
    {
        if let Some(item) = decl.child_by_field_name("argument") {
            rust_paths(text, item, |part, full| {
                if part.kind() == "use_wildcard" {
                    globs.push(full);
                    return;
                }
                if let Some((module, name)) = full
                    .rsplit_once("::")
                    .or_else(|| field(text, part, "alias").map(|_| ("", full.as_str())))
                {
                    let alias = field(text, part, "alias").unwrap_or(name);
                    let binding = (module.into(), name.into());
                    imports
                        .entry(alias.into())
                        .and_modify(|old| {
                            if *old != binding {
                                *old = Default::default()
                            }
                        })
                        .or_insert(binding);
                }
            });
        }
    }
    (imports, globs)
}
pub fn rust_use(m: &mut Module, text: &str, node: Node, public: bool) {
    rust_paths(text, node, |part, full| {
        if part.kind() == "use_wildcard" {
            m.globs.push(full);
            return;
        }
        if let Some((module, name)) = full
            .rsplit_once("::")
            .or_else(|| field(text, part, "alias").map(|_| ("", full.as_str())))
        {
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
pub fn rust_paths(text: &str, node: Node, mut visit: impl FnMut(Node, String)) {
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
pub fn rust_receiver(mut qualifier: &str, call: Node) -> Receiver {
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

// Only keep syntax that clarifies a branch or fallible step. Never copy argument text.
pub fn rust_operation(text: &str, n: Node, name: &str) -> Option<Box<str>> {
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

pub trait RustImports {
    fn type_path(&self, n: Node, path: &str) -> Option<String>;
    fn rust_scope(&mut self, text: &str, scope: Node);
}
impl RustImports for LocalImports {
    fn type_path(&self, n: Node, path: &str) -> Option<String> {
        let head = path.split("::").next()?;
        if let Some(binding) = self.lookup(n, head) {
            return match binding {
                Receiver::Imported(src, key) if src.is_empty() => {
                    Some(format!("{key}{}", &path[head.len()..]))
                }
                Receiver::Imported(src, key) => {
                    Some(format!("{src}::{key}{}", &path[head.len()..]))
                }
                _ => None,
            };
        }
        for block in ancestors(n).filter(|a| a.kind() == "mod_item") {
            if let Some(prefix) = self
                .declarations
                .get(&block.id())
                .and_then(|items| items.get(head))
            {
                return Some(format!("{prefix}::{path}"));
            }
            if !self.parent_globs.contains(&block.id()) {
                break;
            }
        }
        None
    }
    fn rust_scope(&mut self, text: &str, scope: Node) {
        if let Some(block) = scope.parent().filter(|p| p.kind() == "mod_item") {
            let mut parts = ancestors(scope)
                .filter(|a| a.kind() == "mod_item")
                .filter_map(|a| field(text, a, "name"))
                .collect::<Vec<_>>();
            parts.reverse();
            let prefix = format!("self::{}", parts.join("::"));
            let mut cursor = scope.walk();
            for item in scope.named_children(&mut cursor) {
                if matches!(
                    item.kind(),
                    "struct_item" | "enum_item" | "trait_item" | "mod_item"
                ) && let Some(name) = field(text, item, "name")
                {
                    self.declarations
                        .entry(block.id())
                        .or_default()
                        .insert(name.into(), prefix.clone());
                }
            }
        }
        let mut cursor = scope.walk();
        for decl in scope
            .named_children(&mut cursor)
            .filter(|n| n.kind() == "use_declaration")
        {
            let Some(item) = decl.child_by_field_name("argument") else {
                continue;
            };
            rust_paths(text, item, |part, full| {
                let Some((src, name)) = full
                    .rsplit_once("::")
                    .or_else(|| field(text, part, "alias").map(|_| ("", full.as_str())))
                else {
                    return;
                };
                if name == "*" {
                    if src == "super"
                        && let Some(block) = scope.parent().filter(|n| n.kind() == "mod_item")
                    {
                        self.parent_globs.insert(block.id());
                    }
                    return;
                }
                let key = field(text, part, "alias").unwrap_or(name);
                // Resolve package-qualified imports through the workspace namespace.
                let receiver = match rust_receiver(src, decl) {
                    Receiver::Named(path) => Receiver::Imported(path, name.into()),
                    _ => Receiver::Unknown,
                };
                self.bindings
                    .entry(scope.id())
                    .or_default()
                    .entry(key.into())
                    .and_modify(|old| old.receiver = Receiver::Unknown)
                    .or_insert(LocalImport {
                        block: None,
                        end: 0,
                        receiver,
                        replaced: None,
                    });
            });
        }
    }
}

// Keep only explicit, simple path types. Stop at the closest binding, even
// when it has no type. A shadowed parameter cannot establish a receiver.
pub fn typed_receiver<'a>(
    text: &str,
    call: Node<'a>,
    name: &str,
    blocks: &mut BlockBindings<'a>,
) -> Option<Receiver> {
    fn annotated(text: &str, node: Node, name: &str) -> Option<Receiver> {
        if field(text, node, "pattern")? != name {
            return None;
        }
        let mut ty = node.child_by_field_name("type")?;
        if ty.kind() == "reference_type"
            && ty.child_by_field_name("type")?.kind() == "reference_type"
        {
            return None;
        }
        while ty.kind() == "reference_type" {
            ty = ty.child_by_field_name("type")?;
        }
        if !matches!(ty.kind(), "type_identifier" | "scoped_type_identifier") {
            return None;
        }
        let path = raw(text, ty);
        if ancestors(node)
            .filter_map(|n| n.child_by_field_name("type_parameters"))
            .any(|params| {
                let mut cursor = params.walk();
                params
                    .named_children(&mut cursor)
                    .any(|v| field(text, v, "name") == Some(path))
            })
        {
            return None;
        }
        Some(if path == "Self" {
            Receiver::This
        } else {
            Receiver::Typed(path.into())
        })
    }
    for scope in ancestors(call) {
        match scope.kind() {
            "block" => {
                for &stmt in block_bindings(scope, blocks).iter().rev() {
                    if stmt.kind() == "let_declaration"
                        && stmt.end_byte() <= call.start_byte()
                        && stmt
                            .child_by_field_name("pattern")
                            .is_some_and(|p| parameter_binds(text, p, name))
                    {
                        return annotated(text, stmt, name);
                    }
                }
            }
            "function_item" => {
                let params = scope.child_by_field_name("parameters")?;
                let mut cursor = params.walk();
                return params
                    .named_children(&mut cursor)
                    .find_map(|param| annotated(text, param, name));
            }
            "closure_expression" | "match_arm" | "for_expression" | "if_let_expression"
            | "if_expression" | "while_expression" => return None,
            _ => {}
        }
    }
    None
}

// Macro arguments are token trees. Only accept a complete path with a
// syntactic boundary, never a suffix of a field access or turbofish.
pub fn macro_path(text: &str, id: Node) -> Option<Receiver> {
    let mut current = id;
    while let Some(sep) = current.prev_sibling().filter(|s| s.kind() == "::") {
        current = sep
            .prev_sibling()
            .filter(|v| matches!(v.kind(), "identifier" | "self" | "super" | "crate"))?;
    }
    if current == id
        || current
            .prev_sibling()
            .is_some_and(|s| !matches!(s.kind(), "(" | "[" | "{" | "," | "!" | "&" | "=" | ":"))
    {
        return None;
    }
    let path = text[current.start_byte()..id.prev_sibling()?.start_byte()].trim();
    Some(rust_receiver(path, id))
}
// Rust macro arguments are token trees. Collect candidate calls inside
// standard expression macros only. Opaque token streams remain LSP candidates.
pub fn macro_call(m: &Module, text: &str, id: Node) -> bool {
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
            return macros::expression(&m.imports, text, node, id);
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

// Match only top-level qualified patterns. Guards and nested patterns are
// not dispatchers for the outer enum.
pub fn variants(text: &str, pattern: Node, output: &mut Vec<String>) {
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

use codegraph_rust_syntax::block_bindings;
