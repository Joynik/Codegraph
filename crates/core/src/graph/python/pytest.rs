//! Follow local pytest injection only when both the producer and binding are unique.
use crate::graph::extract::coordinates;
use crate::syntax::{ancestors, field, raw, walk};
use std::collections::HashMap;
use tree_sitter::Node;

type Target = (usize, usize);
type Calls = HashMap<usize, Target>;

fn children(node: Node) -> impl Iterator<Item = Node> {
    (0..node.named_child_count())
        .filter_map(move |i| node.named_child(i as u32))
        .filter(|n| n.kind() != "comment")
}

fn local(scope: Node, node: Node) -> bool {
    ancestors(node).find(|a| {
        matches!(
            a.kind(),
            "function_definition" | "lambda" | "class_definition"
        )
    }) == Some(scope)
}

fn slots(node: Node) -> Vec<Node> {
    if matches!(
        node.kind(),
        "expression_list" | "tuple" | "pattern_list" | "tuple_pattern"
    ) {
        children(node).collect()
    } else {
        vec![node]
    }
}

// Record every write, including conditional reassignments. A second write
// invalidates the binding rather than relying on statement order alone.
fn writes<'a>(text: &'a str, scope: Node) -> HashMap<&'a str, Option<usize>> {
    let mut result = HashMap::new();
    walk(scope, |n| {
        let lhs = match n.kind() {
            "assignment" | "augmented_assignment" | "for_statement" | "for_in_clause" => {
                n.child_by_field_name("left")
            }
            "function_definition" | "class_definition" | "named_expression" => {
                n.child_by_field_name("name")
            }
            "as_pattern" => n.child_by_field_name("alias"),
            _ => None,
        };
        if let Some(lhs) = lhs
            && local(scope, n)
        {
            for id in slots(lhs) {
                result
                    .entry(raw(text, id))
                    .and_modify(|v| *v = None)
                    .or_insert(Some(n.id()));
            }
        }
    });
    result
}

struct Fixture {
    tuple: bool,
    values: Vec<Option<Target>>,
}

fn producer(text: &str, scope: Node, decorators: &[&str]) -> Option<Fixture> {
    let wrapper = scope.parent()?;
    if wrapper.kind() != "decorated_definition" || wrapper.named_child_count() != 2 {
        return None;
    }
    let decorator = raw(text, wrapper.named_child(0)?);
    if !decorators.contains(&decorator.split('(').next()?.trim()) || decorator.contains("name") {
        return None;
    }
    let body = scope.child_by_field_name("body")?;
    let mut exits = Vec::new();
    walk(body, |n| {
        if matches!(n.kind(), "return_statement" | "yield") && local(scope, n) {
            exits.push(n);
        }
    });
    let [exit] = exits.as_slice() else {
        return None;
    };
    let statement = if exit.kind() == "yield" {
        exit.parent()?
    } else {
        *exit
    };
    if statement.parent() != Some(body) {
        return None;
    }
    let value = exit.named_child(0)?;
    let bindings = writes(text, scope);
    let values = slots(value)
        .into_iter()
        .map(|id| {
            if id.kind() != "identifier" {
                return None;
            }
            let binding = bindings.get(raw(text, id)).copied().flatten()?;
            let fun = children(body).find(|f| {
                f.kind() == "function_definition"
                    && f.id() == binding
                    && f.end_byte() < exit.start_byte()
            })?;
            Some(coordinates(text, fun.child_by_field_name("name")?))
        })
        .collect();
    Some(Fixture {
        tuple: matches!(value.kind(), "tuple" | "expression_list"),
        values,
    })
}

pub(super) fn collect(text: &str, tree: Node) -> Calls {
    let mut calls = Calls::new();
    if !text.contains("fixture") {
        return calls;
    }
    let decorators: Vec<_> = children(tree)
        .filter_map(|node| match node.kind() {
            "import_statement" if raw(text, node).trim() == "import pytest" => {
                Some("@pytest.fixture")
            }
            "import_from_statement" if raw(text, node).trim() == "from pytest import fixture" => {
                Some("@fixture")
            }
            _ => None,
        })
        .collect();
    if decorators.is_empty() {
        return calls;
    }
    let functions: Vec<_> = children(tree)
        .filter_map(|n| {
            let f = if n.kind() == "decorated_definition" {
                n.child_by_field_name("definition")?
            } else {
                n
            };
            (f.kind() == "function_definition").then_some((field(text, f, "name")?, f))
        })
        .collect();
    let mut fixtures = HashMap::new();
    for &(name, f) in &functions {
        fixtures
            .entry(name)
            .and_modify(|v| *v = None)
            .or_insert_with(|| producer(text, f, &decorators));
    }
    fixtures.retain(|_, value| value.is_some());
    if fixtures.is_empty() {
        return calls;
    }
    for &(name, f) in &functions {
        if !name.starts_with("test") {
            continue;
        }
        let (Some(params), Some(body)) = (
            f.child_by_field_name("parameters"),
            f.child_by_field_name("body"),
        ) else {
            continue;
        };
        let bindings = writes(text, f);
        let mut targets = HashMap::new();
        for param in children(params) {
            let id = match param.kind() {
                "identifier" => param,
                "typed_parameter" => match param.named_child(0) {
                    Some(n) => n,
                    None => continue,
                },
                _ => continue,
            };
            let key = raw(text, id);
            let Some(Some(fixture)) = fixtures.get(key) else {
                continue;
            };
            if bindings.contains_key(key) {
                continue;
            }
            if let Some(wrapper) = f.parent().filter(|p| p.kind() == "decorated_definition")
                && children(wrapper)
                    .filter(|n| n.kind() == "decorator")
                    .any(|n| {
                        raw(text, n)
                            .split(|c: char| !c.is_alphanumeric() && c != '_')
                            .any(|s| s == key)
                    })
            {
                continue;
            }
            if !fixture.tuple
                && let [Some(target)] = fixture.values.as_slice()
            {
                targets.insert(key, (0, *target));
            }
            bind_assignments(text, body, key, fixture, &bindings, &mut targets);
        }
        if !targets.is_empty() {
            walk(body, |n| {
                if n.kind() == "call"
                    && let Some(fun) = n.child_by_field_name("function")
                    && fun.kind() == "identifier"
                    && let Some(&(start, target)) = targets.get(raw(text, fun))
                    && n.start_byte() >= start
                    && local(f, n)
                {
                    calls.insert(n.id(), target);
                }
            });
        }
    }
    calls
}

fn bind_assignments<'a>(
    text: &'a str,
    body: Node,
    key: &str,
    fixture: &Fixture,
    bindings: &HashMap<&str, Option<usize>>,
    targets: &mut HashMap<&'a str, (usize, Target)>,
) {
    for stmt in children(body).filter(|n| n.kind() == "expression_statement") {
        let Some(assign) = stmt.named_child(0).filter(|n| n.kind() == "assignment") else {
            continue;
        };
        if field(text, assign, "right") != Some(key) {
            continue;
        }
        let Some(left) = assign.child_by_field_name("left") else {
            continue;
        };
        let ids = slots(left);
        if ids.len() != fixture.values.len()
            || fixture.tuple != matches!(left.kind(), "pattern_list" | "tuple_pattern")
        {
            continue;
        }
        for (id, target) in ids.into_iter().zip(&fixture.values) {
            let alias = raw(text, id);
            if let Some(target) = target
                && id.kind() == "identifier"
                && alias != "_"
                && bindings.get(alias) == Some(&Some(assign.id()))
            {
                targets.insert(alias, (assign.end_byte(), *target));
            }
        }
    }
}
