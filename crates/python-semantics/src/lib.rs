pub use codegraph_python_syntax::{
    Bindings, bases, context_manager, file_mode, invokes_first, lambda_argument,
};
use codegraph_syntax::{field, raw};
use tree_sitter::Node;
// Match operation spellings, never arguments or inferred runtime values.
pub fn effect(
    module: &codegraph_core::graph::Module,
    text: &str,
    node: Node,
    callee: &str,
) -> Option<codegraph_core::graph::Effect> {
    use codegraph_core::graph::Effect::*;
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
pub use flow::{Builder, PythonRules};

// Only exits directly in a guarded suite inherit its condition.
pub fn landmark(text: &str, n: Node) -> Option<codegraph_core::graph::Landmark> {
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
    Some(codegraph_core::graph::Landmark {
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
use codegraph_api::{Receiver, single};
use codegraph_core::graph::{Call, Graph, Id, Names, Paths, import_path};
use codegraph_project::language;
use codegraph_python_syntax::python_import;
use codegraph_syntax::{
    ancestors,
    bindings::{LocalImport, LocalImports},
    walk,
};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};
pub trait PythonLookup {
    fn resolve_python(&self, from: Id, call: &Call, names: &Names, paths: &Paths) -> Option<Id>;
    fn python_file(
        &self,
        path: &Path,
        source: &str,
        paths: &HashMap<PathBuf, usize>,
    ) -> Option<usize>;
    fn invoked(&self, file: usize, outer: &Call, paths: &HashMap<PathBuf, usize>) -> Option<bool>;
}
impl PythonLookup for Graph {
    fn python_file(
        &self,
        path: &Path,
        source: &str,
        paths: &HashMap<PathBuf, usize>,
    ) -> Option<usize> {
        let mut roots = Vec::new();
        if source.starts_with('.') {
            roots.push(import_path(path, source)?);
        } else {
            let root = path
                .ancestors()
                .skip(1)
                .find(|dir| {
                    self.configs.contains_key(&dir.join("pyproject.toml"))
                        || paths.contains_key(&dir.join("setup.py"))
                })
                .unwrap_or(Path::new(""));
            roots.push(root.join(source));
            roots.push(root.join("src").join(source));
        }
        single(
            roots
                .into_iter()
                .flat_map(|p| [p.with_added_extension("py"), p.join("__init__.py")])
                .filter_map(|p| paths.get(&p).copied()),
        )
    }
    fn invoked(&self, file: usize, outer: &Call, paths: &HashMap<PathBuf, usize>) -> Option<bool> {
        let module = &self.files[file];
        let (index, name) = match &outer.receiver {
            Receiver::Local => match module.imports.get(&outer.name) {
                Some((src, name)) => (self.python_file(&module.path, src, paths)?, name),
                None => (file, &outer.name),
            },
            Receiver::Imported(src, name) => (self.python_file(&module.path, src, paths)?, name),
            _ => return None,
        };
        let dest = &self.files[index];
        if dest.incomplete {
            return None;
        }
        single(dest.functions.iter().filter(|f| {
            f.parent.is_none()
                && ((f.owner.is_empty() && f.name == *name)
                    || (f.owner == *name && matches!(f.name.as_str(), "__new__" | "__init__")))
        }))
        .map(|f| f.invokes_first)
    }

    fn resolve_python(
        &self,
        from: Id,
        call: &Call,
        names: &HashMap<String, Vec<Id>>,
        paths: &HashMap<PathBuf, usize>,
    ) -> Option<Id> {
        let module = &self.files[from.0];
        let local = |id: Id| self.function(id);
        match &call.receiver {
            Receiver::Fixture(line, col) => module
                .functions
                .iter()
                .position(|f| (f.line, f.col) == (*line, *col))
                .map(|i| (from.0, i)),
            Receiver::Unknown | Receiver::Forwarded | Receiver::Inferred(..) => None,
            Receiver::Imported(src, name) => self.imported_by::<Py>(from.0, src, name, paths),
            Receiver::Namespace(alias) => {
                let (src, key) = module.imports.get(alias)?;
                if key != "*" {
                    if src.is_empty() || key.is_empty() {
                        return None;
                    }
                    // from pkg import submodule [as alias]
                    let submodule = format!("{}/{}", src.trim_end_matches('/'), key);
                    return self.imported_by::<Py>(from.0, &submodule, &call.name, paths);
                }
                self.imported_by::<Py>(from.0, src, &call.name, paths)
            }
            Receiver::TraitMethod(..) | Receiver::Typed(_) => None,
            Receiver::This | Receiver::Super | Receiver::Named(_) => {
                let owner = match &call.receiver {
                    Receiver::Named(s) => s,
                    _ => &local(from).owner,
                };
                let skip = usize::from(call.receiver == Receiver::Super);
                PythonRules {
                    graph: self,
                    paths,
                    names,
                }
                .lookup(from.0, owner, &call.name, skip)
            }
            Receiver::Local => self.local_binding::<Py>(from, call, names, paths),
        }
    }
}
struct Py;
impl codegraph_core::graph::bindings::Bindings for Py {
    const FOLLOW_IMPORTS: bool = true;
    fn accepts(p: &Path) -> bool {
        language(p) == Some("python")
    }
    fn source(graph: &Graph, file: usize, source: &str, paths: &Paths) -> Option<usize> {
        graph.python_file(&graph.files[file].path, source, paths)
    }
}
pub fn collect(path: &Path, text: &str, tree: Node) -> LocalImports {
    let mut result = LocalImports::default();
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
            let names = result.bindings.entry(scope.id()).or_default();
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
                            block: None,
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
                .bindings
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
        let receiver = {
            python_import(text, item).map_or(Receiver::Unknown, |(_, (src, name))| {
                Receiver::Imported(src, name)
            })
        };
        result
            .bindings
            .entry(scope.id())
            .or_default()
            .entry(key.into())
            .and_modify(|binding| {
                binding.receiver = Receiver::Unknown;
                binding.replaced = None;
            })
            .or_insert(LocalImport {
                block: stmt.parent().map(|b| b.id()),
                end: stmt.end_byte(),
                receiver,
                replaced: None,
            });
    });
    result
}

pub mod observe;

pub mod scan;

mod provider;
pub use provider::Provider;

pub use codegraph_python_syntax::callback;

pub mod effects;

pub mod endpoints;
