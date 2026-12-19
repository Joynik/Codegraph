//! Swift syntax facts. Resolve only unique targets in a compatible source scope.
mod trivia;
use super::extract::coordinates;
use super::*;
use crate::syntax::{ancestors, field, raw, walk};
use tree_sitter::Node;

fn owner(text: &str, n: Node) -> String {
    let mut parts: Vec<_> = ancestors(n)
        .filter(|a| a.kind() == "class_declaration")
        .filter_map(|a| field(text, a, "name"))
        .collect();
    parts.reverse();
    parts.join(".")
}

fn property(n: Node) -> Option<Node> {
    n.child_by_field_name("name")?
        .child_by_field_name("bound_identifier")
}

fn constructor(text: &str, call: Node) -> Option<String> {
    let id = call.named_child(0)?;
    (id.kind() == "simple_identifier" && raw(text, id).starts_with(char::is_uppercase))
        .then(|| raw(text, id).to_owned())
}

fn named_type(text: &str, n: Node) -> Option<String> {
    let mut cursor = n.walk();
    let ty = n
        .named_children(&mut cursor)
        .find(|c| matches!(c.kind(), "type_annotation" | "user_type"))?;
    let ty = if ty.kind() == "type_annotation" {
        ty.child_by_field_name("name")?
    } else {
        ty
    };
    (ty.kind() == "user_type").then(|| raw(text, ty).to_owned())
}

struct Binding {
    visible_from: usize,
    ty: Option<String>,
}
type Bindings = HashMap<usize, HashMap<String, Binding>>;

fn lookup<'a>(bindings: &'a Bindings, n: Node, name: &str) -> Option<&'a Option<String>> {
    ancestors(n).find_map(|a| {
        let binding = bindings.get(&a.id())?.get(name)?;
        (n.start_byte() >= binding.visible_from).then_some(&binding.ty)
    })
}

fn callee<'t>(text: &str, n: Node<'t>, bindings: &Bindings) -> Option<(Node<'t>, Receiver)> {
    let mut fun = n.named_child(0)?;
    // Swift's grammar can wrap the last operand inside the callee.
    while matches!(fun.kind(), "prefix_expression" | "additive_expression") {
        fun = fun.named_child(fun.named_child_count().checked_sub(1)? as u32)?;
    }
    match fun.kind() {
        "simple_identifier" => {
            let receiver = if lookup(bindings, n, raw(text, fun)).is_some() {
                Receiver::Unknown
            } else {
                Receiver::Local
            };
            Some((fun, receiver))
        }
        "navigation_expression" => {
            let id = fun
                .child_by_field_name("suffix")?
                .child_by_field_name("suffix")?;
            let target = fun.child_by_field_name("target")?;
            let name = raw(text, target);
            let receiver = match target.kind() {
                "self_expression" => Receiver::This,
                "simple_identifier" if name == "Self" => Receiver::This,
                "simple_identifier" if name.starts_with(char::is_uppercase) => {
                    Receiver::Named(name.into())
                }
                "simple_identifier" => lookup(bindings, n, name)
                    .cloned()
                    .flatten()
                    .map(Receiver::Named)
                    .unwrap_or(Receiver::Unknown),
                "call_expression" => constructor(text, target)
                    .map(Receiver::Named)
                    .unwrap_or(Receiver::Unknown),
                _ => Receiver::Unknown,
            };
            Some((id, receiver))
        }
        _ => None,
    }
}

pub(super) fn collect(module: &mut Module, text: &str, tree: Node) {
    module.swift_hashes = Some((
        xxhash_rust::xxh3::xxh3_128(text.as_bytes()),
        trivia::fingerprint(text, tree),
    ));
    let mut scopes = HashMap::new();
    let mut bindings = Bindings::new();
    let test = crate::is_test_file(&module.path);
    walk(tree, |n| {
        let kind = match n.kind() {
            "class_declaration" => match field(text, n, "declaration_kind") {
                Some("extension") => "extension",
                Some("actor") => "class",
                Some(k) => k,
                None => return,
            },
            "protocol_declaration" => "interface",
            "protocol_function_declaration" => "signature",
            "typealias_declaration" => "type",
            _ => "",
        };
        if !kind.is_empty() {
            if let Some(id) = n.child_by_field_name("name") {
                let (line, column) = coordinates(text, id);
                module.relations.push(Relation {
                    kind: kind.into(),
                    symbol: raw(text, id).into(),
                    detail: owner(text, n),
                    line,
                    column,
                });
            }
            return;
        }
        if matches!(n.kind(), "property_declaration" | "parameter") {
            let id = if n.kind() == "parameter" {
                n.child_by_field_name("name")
            } else {
                property(n)
            };
            if let (Some(id), Some(scope)) = (id, n.parent()) {
                let ty = named_type(text, n).or_else(|| {
                    let v = n.child_by_field_name("value")?;
                    (v.kind() == "call_expression")
                        .then(|| constructor(text, v))
                        .flatten()
                });
                bindings.entry(scope.id()).or_default().insert(
                    raw(text, id).into(),
                    Binding {
                        visible_from: if scope.kind() == "statements" {
                            n.end_byte()
                        } else {
                            0
                        },
                        ty,
                    },
                );
            }
        }
        let id = match n.kind() {
            "function_declaration" | "init_declaration" => n.child_by_field_name("name"),
            "property_declaration" if n.child_by_field_name("computed_value").is_some() => {
                property(n)
            }
            "call_expression" => None,
            _ => return,
        };
        let parent = ancestors(n).find_map(|a| scopes.get(&a.id()).copied());
        if let Some(id) = id {
            let (line, col) = coordinates(text, id);
            if n.kind() == "property_declaration" {
                module.relations.push(Relation {
                    kind: "computed-property".into(),
                    symbol: raw(text, id).into(),
                    detail: owner(text, n),
                    line,
                    column: col,
                });
            }
            let owner = parent
                .map(|i: usize| module.functions[i].label())
                .unwrap_or_else(|| owner(text, n));
            scopes.insert(n.id(), module.functions.len());
            module.functions.push(Function {
                name: raw(text, id).trim_matches('`').into(),
                owner,
                line,
                col,
                end: n.end_position().row + 1,
                test,
                parent,
                invokes_first: false,
                flow: vec![],
                calls: vec![],
            });
        } else if n.kind() == "call_expression"
            && let Some(from) = parent
            && let Some((id, receiver)) = callee(text, n, &bindings)
        {
            let (line, col) = coordinates(text, id);
            let (name, receiver) = match (receiver, constructor(text, n)) {
                (Receiver::Local, Some(ty)) => ("init".into(), Receiver::Named(ty)),
                (receiver, _) => (raw(text, id).trim_matches('`').into(), receiver),
            };
            module.functions[from].calls.push(Call {
                confirmed: false,
                displaced: None,
                name,
                line,
                col,
                receiver,
                to: None,
                render: false,
                callback: false,
                lambda_body: false,
                via: None,
                immediate: false,
                operation: None,
                effect: None,
                context_manager: false,
                file_mode: None,
            });
        }
    });
}

fn scope(path: &Path) -> &Path {
    for parent in path.ancestors().skip(1) {
        if parent
            .parent()
            .is_some_and(|p| p.ends_with("Sources") || p.ends_with("Tests"))
        {
            return parent;
        }
    }
    path.parent().unwrap_or(path)
}

pub(super) fn resolve(graph: &Graph, from: Id, call: &Call, candidates: &[Id]) -> Option<Id> {
    let file = &graph.files[from.0].path;
    let mut current = from;
    let mut owner = graph.function(current).owner.as_str();
    if call.receiver == Receiver::Local {
        loop {
            let mut nested = candidates
                .iter()
                .copied()
                .filter(|&id| id.0 == from.0 && graph.function(id).parent == Some(current.1));
            if let Some(id) = nested.next() {
                return nested.next().is_none().then_some(id);
            }
            let Some(parent) = graph.function(current).parent else {
                break;
            };
            current.1 = parent;
            owner = &graph.function(current).owner;
        }
    }
    let expected = match &call.receiver {
        Receiver::Local | Receiver::This => owner,
        Receiver::Named(ty) => ty.as_str(),
        _ => return None,
    };
    let matching = |ty| {
        candidates.iter().copied().filter(move |&id| {
            let path = &graph.files[id.0].path;
            let f = graph.function(id);
            f.parent.is_none()
                && f.owner == ty
                && language(path) == Some("swift")
                && scope(file) == scope(path)
        })
    };
    let mut hits = matching(expected);
    if let Some(hit) = hits.next() {
        return hits.next().is_none().then_some(hit);
    }
    if call.receiver == Receiver::Local && !expected.is_empty() {
        single(matching(""))
    } else {
        None
    }
}
