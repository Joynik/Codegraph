pub(super) use codegraph_python_syntax::{
    Bindings, bases, context_manager, file_mode, invokes_first, lambda_argument,
};
use codegraph_syntax::{field, raw};
use tree_sitter::Node;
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

mod flow;
pub(super) use flow::{Builder, PythonRules};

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
