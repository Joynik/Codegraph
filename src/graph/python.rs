//! Resolve simple local Python receivers. Leave dynamic dispatch to the language server.
mod pytest;
use super::Receiver;
use crate::syntax::{ancestors, field, raw, walk};
use std::collections::{HashMap, HashSet};
use tree_sitter::Node;

#[derive(Default)]
pub(super) struct Bindings<'a> {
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
        let mut result = Self {
            fixtures: pytest::collect(text, tree),
            ..Self::default()
        };
        walk(tree, |n| {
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

// Match operation spellings, never arguments or inferred runtime values.
pub(super) fn effect(
    module: &super::Module,
    text: &str,
    node: Node,
    callee: &str,
) -> Option<super::Effect> {
    use super::Effect::*;
    let (owner, method) = if let Some((object, method)) = callee.rsplit_once('.') {
        let namespace = module
            .imports
            .get(object)
            .filter(|(_, key)| key == "*")
            .map(|(src, _)| src.as_str());
        (namespace.unwrap_or(object), method)
    } else {
        let (src, name) = module.imports.get(callee)?;
        (src.as_str(), name.as_str())
    };
    let path = || {
        node.child_by_field_name("function")
            .and_then(|fun| fun.child_by_field_name("object"))
            .and_then(|obj| field(text, obj, "function"))
            .is_some_and(|ctor| matches!(ctor, "Path" | "pathlib.Path"))
            || matches!(owner, "path" | "file" | "filepath")
    };
    Some(match (owner, method) {
        ("os", "remove" | "unlink" | "rmdir") | ("shutil", "rmtree") => Delete,
        ("os", "mkdir" | "makedirs" | "rename" | "replace" | "chmod" | "fsync" | "symlink")
        | ("shutil", "copy" | "copy2" | "copyfile" | "move" | "copytree") => Write,
        (_, "read_text" | "read_bytes") if path() => Read,
        (_, "write_text" | "write_bytes" | "touch" | "mkdir" | "rename" | "replace" | "chmod")
            if path() =>
        {
            Write
        }
        (_, "unlink" | "rmdir") if path() => Delete,
        (
            "subprocess",
            "run" | "Popen" | "check_call" | "check_output" | "call" | "getoutput"
            | "getstatusoutput",
        )
        | ("asyncio", "create_subprocess_exec" | "create_subprocess_shell")
        | ("os", "system" | "popen" | "execv" | "execve") => Process,
        (
            "requests" | "httpx" | "aiohttp",
            "get" | "put" | "post" | "patch" | "delete" | "request" | "options" | "head" | "stream",
        )
        | ("urllib.request" | "urllib/request", "urlopen" | "urlretrieve") => Network,
        (
            "db" | "cursor" | "conn" | "connection" | "session",
            "execute" | "executemany" | "executescript" | "query" | "commit" | "rollback" | "flush"
            | "scalar" | "scalars",
        )
        | ("sqlite3" | "psycopg" | "psycopg2" | "asyncpg", "connect") => Database,
        _ => return None,
    })
}

// Python C3 linearization. Only use complete, local hierarchies.
// Reject cycles, dynamic bases and inconsistent orders instead of guessing.
type Orders = std::collections::BTreeMap<String, Vec<String>>;
pub(super) fn orders(text: &str, tree: Node) -> Orders {
    let mut bases = HashMap::new();
    let mut cur = tree.walk();
    for node in tree
        .named_children(&mut cur)
        .filter(|n| n.kind() == "class_definition")
    {
        let Some(name) = field(text, node, "name") else {
            continue;
        };
        let mut parents = Vec::new();
        if let Some(list) = node.child_by_field_name("superclasses") {
            let mut c = list.walk();
            for base in list.named_children(&mut c) {
                if base.kind() != "identifier" || parents.len() >= 32 {
                    parents = vec![name];
                    break;
                }
                parents.push(raw(text, base));
            }
        }
        bases
            .entry(name)
            .and_modify(|v| *v = vec![name])
            .or_insert(parents);
    }
    fn linearize<'a>(
        name: &'a str,
        bases: &HashMap<&'a str, Vec<&'a str>>,
        memo: &mut HashMap<&'a str, Option<Vec<&'a str>>>,
        depth: usize,
    ) -> Option<Vec<&'a str>> {
        if name == "object" {
            return Some(vec![name]);
        }
        if depth >= 64 {
            return None;
        }
        if let Some(result) = memo.get(name) {
            return result.clone();
        }
        memo.insert(name, None);
        let parents = bases.get(name)?;
        let mut seqs = Vec::new();
        for parent in parents {
            seqs.push(linearize(parent, bases, memo, depth + 1)?);
        }
        seqs.push(parents.clone());
        let mut result = vec![name];
        while seqs.iter().any(|s| !s.is_empty()) {
            if result.len() >= 64 {
                return None;
            }
            let head = seqs
                .iter()
                .filter_map(|s| s.first())
                .find(|x| seqs.iter().all(|s| !s.iter().skip(1).any(|v| v == *x)))?;
            let head = *head;
            result.push(head);
            for s in &mut seqs {
                if s.first() == Some(&head) {
                    s.remove(0);
                }
            }
        }
        memo.insert(name, Some(result.clone()));
        Some(result)
    }
    let mut memo = HashMap::new();
    let mut result = Orders::new();
    for &name in bases.keys() {
        if let Some(order) = linearize(name, &bases, &mut memo, 0) {
            result.insert(
                name.to_owned(),
                order.into_iter().map(str::to_owned).collect(),
            );
        }
    }
    result
}

// Restrict inference to the first positional argument and a straight-line
// invocation in the first statement. No decorators, guards or deferred bodies.
pub(super) fn invokes_first(text: &str, n: Node) -> bool {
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

pub(super) fn lambda_argument(n: Node) -> Option<Node> {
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
pub(super) fn file_mode(text: &str, call: Node, name: &str) -> Option<u16> {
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
pub(super) fn context_manager(call: Node) -> bool {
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

// Only exits directly in a guarded suite inherit its condition.
pub(super) fn landmark(text: &str, n: Node) -> Option<super::Landmark> {
    let mut start = n;
    let role = match n.kind() {
        "with_statement" => "with",
        "except_clause" => "except",
        "finally_clause" => "finally",
        "yield" => "yield",
        "continue_statement" | "raise_statement" | "return_statement" | "break_statement" => {
            let guard = n
                .parent()
                .filter(|a| a.kind() == "block")
                .and_then(|a| a.parent())
                .filter(|a| matches!(a.kind(), "if_statement" | "elif_clause"));
            if let Some(g) = guard {
                start = g;
            }
            match (n.kind(), guard.is_some()) {
                ("continue_statement", true) => "if→continue",
                ("break_statement", true) => "if→break",
                ("raise_statement", true) => "if→raise",
                ("raise_statement", false) => "raise",
                ("return_statement", true)
                    if n.named_child(0).is_some_and(|v| v.kind() == "none") =>
                {
                    "if→return None"
                }
                ("return_statement", true) => "if→return",
                _ => return None,
            }
        }
        _ => return None,
    };
    Some(super::Landmark {
        role: role.into(),
        condition: predicate(text, start),
        line: start.start_position().row + 1,
        end: n.end_position().row + 1,
    })
}

// Reconstruct only known path operands. Never echo a raw argument list.
fn path_arguments(text: &str, args: Node) -> Option<String> {
    let method = args.parent()?.child_by_field_name("function")?;
    let name = field(text, method, "attribute")?;
    match (name, args.named_child_count()) {
        ("resolve" | "is_absolute" | "is_symlink" | "is_dir" | "is_file" | "exists", 0) => {
            Some("()".into())
        }
        ("is_relative_to" | "relative_to" | "samefile", 1) => {
            let arg = args.named_child(0)?;
            let (root, suffix) = match arg.kind() {
                "identifier" => (arg, ""),
                "call" if arg.child_by_field_name("arguments")?.named_child_count() == 0 => {
                    let fun = arg.child_by_field_name("function")?;
                    if field(text, fun, "attribute")? != "resolve" {
                        return None;
                    }
                    (fun.child_by_field_name("object")?, ".resolve()")
                }
                _ => return None,
            };
            if root.kind() != "identifier" || root.byte_range().len() > 48 {
                return None;
            }
            Some(format!("({}{suffix})", raw(text, root)))
        }
        _ => None,
    }
}

// Preserve comparisons and single digits. Omit strings and ordinary argument lists.
// A bounded cursor also avoids recursion for deeply nested expressions.
fn predicate(text: &str, n: Node) -> Option<Box<str>> {
    let condition = n.child_by_field_name("condition")?;
    let mut cursor = condition.walk();
    let mut out = String::new();
    let mut limit = 96;
    loop {
        let part = cursor.node();
        let path_args;
        let token = match part.kind() {
            "string" | "concatenated_string" | "comment" | "float" => "…",
            "argument_list" => {
                path_args = path_arguments(text, part);
                if path_args.is_some() {
                    limit = 144;
                }
                path_args.as_deref().unwrap_or("(…)")
            }
            "integer" if part.byte_range().len() > 1 => "…",
            _ if cursor.goto_first_child() => continue,
            _ => raw(text, part),
        };
        if out.len() + token.len() > limit {
            out.push('…');
            break;
        }
        if !out.is_empty()
            && part.kind() != "argument_list"
            && !matches!(token, "." | "[" | "]" | ")" | ",")
            && !out.ends_with(['.', '[', '('])
        {
            out.push(' ');
        }
        out.push_str(token);
        while !cursor.goto_next_sibling() {
            if !cursor.goto_parent() {
                return Some(out.into());
            }
        }
    }
    Some(out.into())
}
