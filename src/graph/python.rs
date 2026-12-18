//! Resolve simple local Python receivers. Leave dynamic dispatch to the language server.
use super::Receiver;
use crate::syntax::{ancestors, field, raw, walk};
use std::collections::{HashMap, HashSet};
use tree_sitter::Node;

#[derive(Default)]
pub(super) struct Bindings<'a> {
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
        let mut result = Self::default();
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
        ("os", "mkdir" | "makedirs" | "rename" | "replace")
        | ("shutil", "copy" | "copy2" | "copyfile" | "move" | "copytree") => Write,
        (_, "read_text" | "read_bytes") if path() => Read,
        (_, "write_text" | "write_bytes" | "touch" | "mkdir" | "rename" | "replace") if path() => {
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
