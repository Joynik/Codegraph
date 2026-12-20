//! Resolve simple local Python receivers. Leave dynamic dispatch to the language server.
mod pytest;
use codegraph_api::Receiver;
use codegraph_syntax::{ancestors, field, raw, walk};
use std::collections::{HashMap, HashSet};
use tree_sitter::Node;

#[derive(Default)]
pub struct Bindings<'a> {
    fixtures: HashMap<usize, (usize, usize)>,
    classes: HashSet<&'a str>,
    instances: HashMap<(usize, &'a str), Option<(usize, &'a str)>>,
}

fn constructor<'a>(text: &'a str, n: Node) -> Option<&'a str> {
    if n.kind() != "call" {
        return None;
    }
    let fun = n.child_by_field_name("function")?;
    (fun.kind() == "identifier").then(|| raw(text, fun))
}

impl<'a> Bindings<'a> {
    pub fn collect(text: &'a str, tree: Node) -> Self {
        Self::collect_with(text, tree, |_| {})
    }
    /// Allow another independent prepass to share the same named-node traversal.
    pub fn collect_with<'t>(
        text: &'a str,
        tree: Node<'t>,
        mut observe: impl FnMut(Node<'t>),
    ) -> Self {
        let mut result = Self {
            fixtures: pytest::collect(text, tree),
            ..Self::default()
        };
        walk(tree, |n| {
            observe(n);
            if n.kind() == "class_definition"
                && n.parent() == Some(tree)
                && let Some(name) = field(text, n, "name")
            {
                result.classes.insert(name);
            }
            if !matches!(
                n.kind(),
                "assignment" | "augmented_assignment" | "for_statement" | "named_expression"
            ) {
                return;
            }
            let Some(left) = n
                .child_by_field_name("left")
                .or_else(|| n.child_by_field_name("name"))
            else {
                return;
            };
            let Some(scope) = ancestors(n).find(|a| a.kind() == "function_definition") else {
                return;
            };
            let value = if n.kind() == "assignment"
                && n.parent().and_then(|p| p.parent()) == scope.child_by_field_name("body")
            {
                n.child_by_field_name("right")
                    .and_then(|v| constructor(text, v))
                    .map(|name| (n.end_byte(), name))
            } else {
                None
            };
            result
                .instances
                .entry((scope.id(), raw(text, left)))
                .and_modify(|old| *old = None)
                .or_insert(value);
        });
        result
    }

    pub fn receiver(&self, text: &str, n: Node) -> Option<Receiver> {
        if let Some(&(line, col)) = self.fixtures.get(&n.id()) {
            return Some(Receiver::Fixture(line, col));
        }
        let obj = n
            .child_by_field_name("function")?
            .child_by_field_name("object")?;
        let name = raw(text, obj);
        let scope = ancestors(n).find(|a| a.kind() == "function_definition")?;
        let binding = self.instances.get(&(scope.id(), name));
        if matches!(name, "self" | "cls" | "super()") {
            let params = scope.child_by_field_name("parameters")?;
            let first = params
                .named_child(0)
                .map(|p| raw(text, p).split(':').next().unwrap_or("").trim());
            if binding.is_some() || (name != "super()" && first != Some(name)) {
                return Some(Receiver::Unknown);
            }
            return Some(if name == "super()" {
                Receiver::Super
            } else {
                Receiver::This
            });
        }
        let class = if let Some(binding) = binding {
            let (end, class) = (*binding)?;
            if end > n.start_byte() {
                return None;
            }
            class
        } else {
            constructor(text, obj).unwrap_or(name)
        };
        // Python treats an assignment anywhere in the function as a local binding.
        if self.instances.contains_key(&(scope.id(), class)) {
            return Some(Receiver::Unknown);
        }
        if !self.classes.contains(class) {
            return None;
        }
        let params = scope.child_by_field_name("parameters")?;
        if raw(text, params)
            .split(|c: char| !c.is_alphanumeric() && c != '_')
            .any(|s| s == class)
        {
            return None;
        }
        Some(Receiver::Named(class.into()))
    }
}

/// Store declarations, not file IDs. Rebuild the hierarchy at link time.
pub fn bases(text: &str, tree: Node) -> std::collections::BTreeMap<String, Vec<String>> {
    let mut out = std::collections::BTreeMap::new();
    let mut cursor = tree.walk();
    for item in tree.named_children(&mut cursor) {
        let n = item.child_by_field_name("definition").unwrap_or(item);
        if n.kind() != "class_definition" {
            continue;
        }
        let Some(name) = field(text, n, "name") else {
            continue;
        };
        let mut parents = Vec::new();
        if let Some(list) = n.child_by_field_name("superclasses") {
            let mut c = list.walk();
            for base in list.named_children(&mut c) {
                if matches!(base.kind(), "comment" | "keyword_argument") {
                    continue;
                }
                let path = raw(text, base).split('[').next().unwrap_or("").trim();
                if parents.len() >= 32
                    || path.is_empty()
                    || !path
                        .chars()
                        .all(|c| c.is_alphanumeric() || "._".contains(c))
                {
                    parents = vec![name.to_owned()];
                    break;
                }
                parents.push(path.to_owned());
            }
        }
        out.entry(name.to_owned())
            .and_modify(|v| *v = vec![name.to_owned()])
            .or_insert(parents);
    }
    out
}

// Restrict inference to the first positional argument and a straight-line
// invocation in the first statement. No decorators, guards or deferred bodies.
pub fn invokes_first(text: &str, n: Node) -> bool {
    if n.kind() != "function_definition"
        || n.parent()
            .is_some_and(|p| p.kind() == "decorated_definition")
        || raw(text, n).starts_with("async ")
    {
        return false;
    }
    let offset = u32::from(matches!(
        field(text, n, "name"),
        Some("__new__" | "__init__")
    ));
    let Some(mut param) = n
        .child_by_field_name("parameters")
        .and_then(|v| v.named_child(offset))
    else {
        return false;
    };
    if param.kind() == "typed_parameter"
        && let Some(id) = param.named_child(0)
    {
        param = id;
    }
    let Some(body) = n.child_by_field_name("body") else {
        return false;
    };
    if param.kind() != "identifier" || raw(text, body).contains("yield") {
        return false;
    }
    let Some(stmt) = body.named_child(0) else {
        return false;
    };
    let mut found = false;
    walk(stmt, |site| {
        if constructor(text, site) == Some(raw(text, param))
            && ancestors(site).take_while(|a| *a != body).all(|a| {
                matches!(
                    a.kind(),
                    "call"
                        | "argument_list"
                        | "parenthesized_expression"
                        | "assignment"
                        | "return_statement"
                        | "expression_statement"
                )
            })
        {
            found = true;
        }
    });
    found
}

pub fn lambda_argument(n: Node) -> Option<Node> {
    let lambda = ancestors(n).find(|a| a.kind() == "lambda")?;
    let args = lambda.parent()?;
    if args.kind() != "argument_list"
        || args.named_child(0) != Some(lambda)
        || ancestors(args)
            .take_while(|a| a.kind() != "function_definition")
            .any(|a| a.kind() == "lambda")
    {
        return None;
    }
    let fun = args.parent()?.child_by_field_name("function")?;
    (fun.kind() == "identifier").then_some(fun)
}

// Retain the permission bits only. Never copy argument text into the graph.
pub fn file_mode(text: &str, call: Node, name: &str) -> Option<u16> {
    let position = match name {
        "atomic_write" => 2,
        "mkdir" | "chmod" => {
            let fun = call.child_by_field_name("function")?;
            match field(text, fun, "object") {
                None | Some("os") => 1,
                Some(_) => 0,
            }
        }
        _ => return None,
    };
    let args = call.child_by_field_name("arguments")?;
    let mut cursor = args.walk();
    let mut pos = 0;
    for arg in args.named_children(&mut cursor) {
        let value = match arg.kind() {
            "comment" => continue,
            "list_splat" | "dictionary_splat" => return None,
            "keyword_argument" if field(text, arg, "name") == Some("mode") => {
                arg.child_by_field_name("value")?
            }
            "keyword_argument" => continue,
            _ if pos == position => arg,
            _ => {
                pos += 1;
                continue;
            }
        };
        if value.kind() != "integer" || !(5..=6).contains(&value.byte_range().len()) {
            return None;
        }
        let literal = raw(text, value);
        let digits = literal
            .strip_prefix("0o")
            .or_else(|| literal.strip_prefix("0O"))?;
        return u16::from_str_radix(digits, 8).ok();
    }
    None
}

// Only the expression bound by "with" sets up the context, not its arguments.
pub fn context_manager(call: Node) -> bool {
    let mut parent = call.parent();
    while let Some(node) = parent {
        match node.kind() {
            "with_item" => return true,
            "as_pattern" | "parenthesized_expression" => parent = node.parent(),
            _ => break,
        }
    }
    false
}

pub fn python_import(text: &str, n: Node) -> Option<(String, (String, String))> {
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

pub mod callback;
