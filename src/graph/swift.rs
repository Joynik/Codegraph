//! Swift syntax facts. Resolve only unique targets in a compatible source scope.
pub(super) mod flow;
mod trivia;
use signature::{Arguments, Parameter};

#[derive(Default, Clone, Serialize, Deserialize)]
pub(super) struct Data {
    pub(super) targets: Vec<targets::Build>,
    imports: Vec<String>,
    properties: Vec<usize>,
    params: Vec<Vec<Parameter>>,
    calls: BTreeMap<u64, Arguments>,
    pub(super) parents: BTreeMap<String, Vec<String>>,
}
fn site(line: usize, col: usize) -> u64 {
    ((line as u64) << 32) | col as u64
}
fn children(n: Node) -> impl Iterator<Item = Node> {
    (0..n.named_child_count())
        .filter_map(move |i| n.named_child(i as u32))
        .filter(|v| !v.is_extra())
}
fn args(n: Node) -> Option<Node> {
    children(n)
        .find(|v| v.kind() == "call_suffix")
        .and_then(|s| children(s).find(|v| v.kind() == "value_arguments"))
}
fn package(text: &str, n: Node) -> Option<targets::Build> {
    let kind = raw(text, n.named_child(0)?);
    if !matches!(kind, ".target" | ".testTarget" | ".executableTarget") {
        return None;
    }
    let list = args(n)?;
    let value = |key: &str| {
        children(list)
            .find(|v| field(text, *v, "name") == Some(key))?
            .child_by_field_name("value")
    };
    let literal = |v: Node| {
        (v.kind() == "line_string_literal" && !raw(text, v).contains('\\'))
            .then(|| raw(text, v).trim_matches('"').to_owned())
    };
    let name = literal(value("name")?)?;
    let path = match value("path") {
        Some(v) => literal(v)?,
        None => format!(
            "{}/{name}",
            if kind == ".testTarget" {
                "Tests"
            } else {
                "Sources"
            }
        ),
    };
    let dependencies = value("dependencies")
        .into_iter()
        .flat_map(children)
        .filter_map(|v| {
            literal(v).or_else(|| {
                literal(
                    children(args(v)?)
                        .find(|a| field(text, *a, "name") == Some("name"))?
                        .child_by_field_name("value")?,
                )
            })
        })
        .collect();
    Some(targets::Build {
        name,
        roots: vec![path.into()],
        dependencies,
    })
}
fn parameters(text: &str, n: Node) -> Vec<Parameter> {
    children(n)
        .filter(|v| v.kind() == "parameter")
        .map(|v| {
            let name = field(text, v, "external_name")
                .or_else(|| field(text, v, "name"))
                .unwrap_or("");
            let ty = raw(text, v)
                .split_once(':')
                .map_or("", |(_, s)| s.trim().trim_end_matches('?'));
            Parameter(
                if name == "_" {
                    String::new()
                } else {
                    name.into()
                },
                ty.to_string(),
                v.next_sibling().is_some_and(|v| v.kind() == "="),
            )
        })
        .collect()
}
fn arguments(text: &str, n: Node, bindings: &Bindings) -> Arguments {
    let mut result = Arguments::default();
    if let Some(list) = args(n) {
        for a in children(list).filter(|v| v.kind() == "value_argument") {
            let Some(v) = a.child_by_field_name("value") else {
                continue;
            };
            let ty = match v.kind() {
                "line_string_literal" | "multi_line_string_literal" => Some("String".to_owned()),
                "integer_literal" => Some("<integer-literal>".into()),
                "boolean_literal" => Some("Bool".into()),
                "real_literal" => Some("Double".into()),
                "simple_identifier" => lookup(bindings, v, raw(text, v)).cloned().flatten(),
                "call_expression" => constructor(text, v),
                _ => None,
            };
            result.0.push((
                field(text, a, "name").unwrap_or("").into(),
                ty.unwrap_or_default(),
            ));
        }
    }
    for suffix in children(n).filter(|v| v.kind() == "call_suffix") {
        for _ in children(suffix).filter(|v| v.kind() == "lambda_literal") {
            result.0.push(("<closure>".into(), String::new()));
        }
    }
    result
}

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
    // Retry once on contextual identifiers and slash-star in literal text.
    // Use only a complete tree with the original byte offsets and source.
    let retry = if tree.has_error() {
        let normalized = text.replace("\"/*", "\"/x").replace("prefix +", "prefiX +");
        (normalized != text)
            .then(|| {
                crate::syntax::parse(&module.path, &normalized)
                    .ok()
                    .flatten()
            })
            .flatten()
            .filter(|t| !t.root_node().has_error())
    } else {
        None
    };
    let original = tree;
    let tree = retry.as_ref().map_or(tree, |t| t.root_node());
    module.incomplete = tree.has_error();
    if tree.has_error() || retry.is_some() {
        let mut first = None;
        walk(original, |v| {
            if first.is_none() && (v.is_error() || v.has_error() && v.named_child_count() == 0) {
                first = Some(coordinates(text, v))
            }
        });
        let (line, column) = first.unwrap_or((1, 1));
        module.relations.push(Relation {
            kind: if retry.is_some() {
                "parser-recovery"
            } else {
                "parse-error"
            }
            .into(),
            symbol: "Swift".into(),
            detail: String::new(),
            line,
            column,
        });
    }
    let mut data = Data::default();
    let mut flow = flow::Builder::default();
    let mut scopes = HashMap::new();
    let mut bindings = Bindings::new();
    let test = crate::is_test_file(&module.path);
    walk(tree, |n| {
        if n.kind() == "import_declaration"
            && let Some(id) = children(n).find(|v| v.kind() == "identifier")
        {
            data.imports.push(raw(text, id).into());
        }
        if module.path.ends_with("Package.swift")
            && n.kind() == "call_expression"
            && let Some(build) = package(text, n)
        {
            data.targets.push(build)
        }
        flow.observe(text, n, &mut data, module.functions.len());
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
                data.properties.push(module.functions.len());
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
            data.params.push(parameters(text, n));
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
            let receiver = flow.receiver(text, n, receiver, &module.functions[from].owner);
            let args = arguments(text, n, &bindings);
            if !args.0.is_empty() {
                data.calls.insert(site(line, col), args);
            }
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
    module.swift = Some(Box::new(data));
    module.facts = Some(Box::new(flow.facts));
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
        Receiver::Named(ty) if ty == "Self" => owner,
        Receiver::Named(ty) => ty.as_str(),
        _ => return None,
    };
    let result = method(graph, from, call, candidates, expected);
    if result.is_none() && call.receiver == Receiver::Local && !expected.is_empty() {
        method(graph, from, call, candidates, "")
    } else {
        result
    }
}

fn visible(g: &Graph, a: usize, b: usize) -> bool {
    if a == b {
        return true;
    }
    let m = &g.files[a];
    g.targets
        .visible(a, b, &m.swift.as_ref().unwrap().imports)
        .unwrap_or_else(|| scope(&m.path) == scope(&g.files[b].path))
}
fn method(g: &Graph, from: Id, call: &Call, candidates: &[Id], expected: &str) -> Option<Id> {
    let data = g.files[from.0].swift.as_ref()?;
    let empty = Arguments::default();
    let args = data.calls.get(&site(call.line, call.col)).unwrap_or(&empty);
    signature::best(candidates.iter().copied().filter_map(|id| {
        let dest = &g.files[id.0];
        let f = g.function(id);
        let params = dest.swift.as_ref()?.params.get(id.1)?;
        if dest.swift.as_ref()?.properties.contains(&id.1)
            || f.parent.is_some()
            || !visible(g, from.0, id.0)
        {
            return None;
        }
        let owner = if f.owner == expected {
            4
        } else if f
            .owner
            .strip_suffix(expected)
            .is_some_and(|v| v.strip_suffix('.') == Some(g.function(from).owner.as_str()))
        {
            3
        } else if !f.owner.is_empty() && flow::inherits(g, from.0, expected, &f.owner) {
            2
        } else {
            return None;
        };
        Some((id, owner * 100 + args.score(params)?))
    }))
}
