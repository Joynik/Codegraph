use crate as python;
use codegraph_api::Frontend;
use codegraph_api::Receiver;
use codegraph_core::graph::Module;
use codegraph_frontend::{Observer, Scan, Sites, call, function};
use codegraph_syntax::coordinates;
use codegraph_syntax::{
    BlockBindings, ancestors, block_bindings, field, parameter_binds, raw, walk,
};
use tree_sitter::Node;
fn class<'a>(text: &'a str, n: Node) -> Option<&'a str> {
    ancestors(n).find_map(|a| match a.kind() {
        "class_definition" => field(text, a, "name"),
        _ => None,
    })
}
fn call_target<'a>(
    m: &Module,
    text: &str,
    n: Node<'a>,
    bindings: &mut BlockBindings<'a>,
) -> Option<(Node<'a>, Receiver, bool)> {
    if n.kind() != "call" {
        return None;
    }
    let render = false;
    let fun = n.child_by_field_name("function")?;
    let fun = codegraph_frontend::unwrap(fun, |kind| {
        matches!(kind, "parenthesized_expression" | "await_expression")
    })?;
    let (id, receiver) = match fun.kind() {
        "identifier" => (fun, Receiver::Local),
        "attribute" => {
            let id = ["property", "field", "attribute"]
                .into_iter()
                .find_map(|key| fun.child_by_field_name(key))?;
            let receiver = field(text, fun, "object").or_else(|| field(text, fun, "value"));
            (
                id,
                if receiver == Some("self") || receiver == Some("this") {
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
fn shadowed<'tree>(
    _m: &Module,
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
        if !matches!(a.kind(), "block" | "statement_block") {
            return false;
        }
        let candidates = block_bindings(a, bindings, |v| v.kind() == "expression_statement");
        candidates.iter().copied().any(|s| {
            s.kind() == "expression_statement"
                && s.named_child(0).is_some_and(|v| {
                    v.kind() == "assignment" && field(text, v, "left") == Some(name)
                })
        })
    })
}
// The graph keeps methods of a local class under the enclosing function.
// Python name lookup skips that class namespace, even for recursive calls.
#[derive(Default)]
struct Lexical<'a> {
    members: std::collections::HashSet<(usize, &'a str)>,
    functions: std::collections::HashMap<(usize, &'a str), Option<Node<'a>>>,
}

impl<'a> Lexical<'a> {
    fn observe(&mut self, text: &'a str, n: Node<'a>) {
        if n.kind() != "function_definition" {
            return;
        }
        let Some(id) = n.child_by_field_name("name") else {
            return;
        };
        let mut scopes =
            ancestors(n).filter(|a| matches!(a.kind(), "class_definition" | "function_definition"));
        let first = scopes.next();
        let name = raw(text, id);
        if first.is_some_and(|a| a.kind() == "class_definition") {
            if let Some(parent) = scopes.find(|a| a.kind() == "function_definition") {
                self.members.insert((parent.id(), name));
            }
        } else {
            self.functions
                .entry((first.map_or(0, |a| a.id()), name))
                .and_modify(|v| *v = None)
                .or_insert(Some(id));
        }
    }

    fn bare(&self, module: &Module, text: &str, n: Node, name: &str) -> Option<Receiver> {
        if self.members.is_empty() {
            return None;
        }
        let scopes = || {
            ancestors(n)
                .filter(|a| a.kind() == "function_definition")
                .map(|a| a.id())
        };
        if !scopes().any(|scope| self.members.contains(&(scope, name))) {
            return None;
        }
        for scope in scopes().chain([0]) {
            if let Some(def) = self.functions.get(&(scope, name)) {
                return Some(def.map_or(Receiver::Unknown, |id| {
                    let (line, col) = coordinates(text, id);
                    Receiver::Fixture(line, col)
                }));
            }
        }
        Some(match module.imports.get(name) {
            Some((path, key)) => Receiver::Imported(path.clone(), key.clone()),
            None => Receiver::Unknown,
        })
    }
}

pub fn collect(
    mut module: Module,
    text: &str,
    tree: Node,
    registrations: &Sites,
    observe: Observer,
) -> Module {
    let file_test = codegraph_project::is_test_file(&module.path);
    let mut scan = Scan::default();
    let mut block_bindings = BlockBindings::new();
    let mut py_flow = python::Builder::default();
    module.base_lists = python::bases(text, tree);
    let mut lexical = Lexical::default();
    let bindings = python::Bindings::collect_with(text, tree, |n| {
        lexical.observe(text, n);
        python::observe_import(&mut py_flow.imports, text, n)
    });
    walk(tree, |n| {
        observe(&mut module, text, n, "python");
        py_flow.observe(text, n, module.functions.len());
        python::observe::observe(&mut module, text, n);
        structural(&mut module, text, n);
        if let Some(mark) = python::landmark(text, n)
            && let Some(scope) = ancestors(n).find(|a| {
                matches!(
                    a.kind(),
                    "function_definition" | "class_definition" | "lambda"
                )
            })
            && let Some(&i) = scan.scopes.get(&scope.id())
        {
            module.functions[i].flow.push(mark);
        }
        let lambda_body = n.kind() == "call"
            && ancestors(n)
                .take_while(|a| {
                    a.kind() != "function_definition" && !scan.scopes.contains_key(&a.id())
                })
                .any(|a| {
                    a.kind() == "lambda"
                        && a.child_by_field_name("body")
                            .is_some_and(|b| b.byte_range().contains(&n.start_byte()))
                });
        let callback = match n.kind() {
            "identifier" => n.parent().is_some_and(|p| {
                p.kind() == "argument_list" && p.parent().is_some_and(|call| call.kind() == "call")
                    || p.kind() == "keyword_argument" && p.child_by_field_name("value") == Some(n)
            }),
            "call" => lambda_body,
            _ => false,
        };
        let def = match n.kind() {
            "function_definition" => n.child_by_field_name("name"),
            "lambda" => python::observe::definition(n),
            _ => None,
        };
        let parent = if n.kind() == "call" || def.is_some() || callback {
            scan.parent(n)
        } else {
            None
        };
        if let Some(id) = def {
            let owner = parent
                .map(|i: usize| module.functions[i].label())
                .unwrap_or_else(|| class(text, n).unwrap_or("").into());
            let test = file_test;
            let mut item = function(text, id, n, owner, parent, test);
            item.invokes_first = python::invokes_first(text, n);
            scan.define(&mut module, n, id, item);
        }
        if let Some((id, mut receiver, _)) = call_target(&module, text, n, &mut block_bindings)
            .or_else(|| {
                (callback && n.kind() == "identifier").then_some((n, Receiver::Local, false))
            })
            && let Some(from) = parent
        {
            let local_imports = &py_flow.imports;
            let name = raw(text, id);
            if let Some(found) = bindings.receiver(text, n) {
                receiver = found;
            }
            if n.kind() == "call"
                && let Some(fun) = n.child_by_field_name("function")
                && let Some(obj) = field(text, fun, "object")
                && let Some(local) = local_imports.lookup(n, obj)
            {
                receiver = match local {
                    Receiver::Imported(src, key)
                        if !key.is_empty()
                            && !shadowed(&module, text, n, obj, &mut block_bindings) =>
                    {
                        Receiver::Imported(
                            if key == "*" {
                                src
                            } else {
                                format!("{src}/{key}")
                            },
                            name.into(),
                        )
                    }
                    _ => Receiver::Unknown,
                };
            }
            if receiver == Receiver::Local {
                if shadowed(&module, text, n, name, &mut block_bindings) {
                    receiver = Receiver::Unknown;
                } else if let Some(local) = local_imports.lookup(n, name) {
                    receiver = local;
                } else if let Some(found) = lexical.bare(&module, text, n, name) {
                    receiver = found;
                }
            }
            if !callback
                && receiver == Receiver::Unknown
                && let Some(key) = py_flow.receiver(text, n)
            {
                receiver = Receiver::Inferred(key, Frontend::named("Python"));
            }
            let effect = if callback {
                None
            } else {
                field(text, n, "function")
                    .and_then(|callee| crate::observe::effect(&module, text, n, callee))
            };
            let mut edge = call(text, id, receiver, callback);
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
            edge.lambda_body = lambda_body;
            edge.via = via;
            if !callback {
                edge.file_mode = python::file_mode(text, n, name);
                edge.context_manager = python::context_manager(n);
            }
            edge.operation = if !callback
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
            };
            edge.effect = effect;
            scan.call(&mut module, from, id, edge);
        }
        if matches!(n.kind(), "identifier") {
            scan.track(text, n, registrations);
        }
    });
    module.facts = Some(Box::new(py_flow.facts));
    scan.finish(&mut module);
    module
}
fn structural(m: &mut Module, text: &str, n: Node) {
    let kind = match n.kind() {
        "class_definition" => "class",
        _ => "",
    };
    let declaration = if kind.is_empty() {
        None
    } else {
        n.child_by_field_name("name").map(|id| (kind, id))
    };
    codegraph_frontend::record(
        m,
        text,
        n,
        declaration,
        crate::observe::import(text, n),
        None,
    );
    crate::observe::relations(m, text, n);
}
