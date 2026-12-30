//! Extract declarations only. Bodies never become indexed definitions.
use super::*;
use codegraph_model::dart::Parameter;

fn callback_types(text: &str, node: Node) -> Option<Vec<String>> {
    let fun = node
        .named_child(0)
        .filter(|t| t.kind() == "function_type")?;
    let args = children(fun).find(|n| n.kind() == "parameter_type_list")?;
    Some(
        children(args)
            .filter(|n| n.kind() == "normal_parameter_type")
            .take(16)
            .map(|n| {
                let inner = n.named_child(0)?;
                let t = inner.child_by_field_name("type").unwrap_or(inner);
                flow::ty(text, t).map(|t| t.0)
            })
            .map(Option::unwrap_or_default)
            .collect(),
    )
}

fn class_members(text: &str, class: Node, name: &str) -> BTreeMap<String, String> {
    let mut members = BTreeMap::new();
    let Some(body) = class.child_by_field_name("body") else {
        return members;
    };
    codegraph_syntax::walk_pruned(body, |n| {
        if members.len() >= 256 {
            return false;
        }
        match n.kind() {
            "function_body" | "function_expression" => return false,
            "constructor_signature"
            | "factory_constructor_signature"
            | "constant_constructor_signature" => {
                if let Some(id) = children(n).filter(|v| v.kind() == "identifier").nth(1) {
                    members.insert(raw(text, id).into(), name.into());
                }
            }
            "function_signature" | "getter_signature" => {
                if let Some(id) = field(text, n, "name") {
                    members.insert(
                        id.into(),
                        field(text, n, "return_type")
                            .unwrap_or_default()
                            .trim_end_matches('?')
                            .into(),
                    );
                }
                return false;
            }
            "declaration" => {
                if let Some(list) = children(n).find(|v| {
                    matches!(
                        v.kind(),
                        "static_final_declaration_list" | "initialized_identifier_list"
                    )
                }) {
                    let ty = children(n)
                        .find(|v| v.kind() == "type")
                        .map_or("", |t| raw(text, t).trim_end_matches('?'));
                    for id in children(list)
                        .filter_map(|n| field(text, n, "name"))
                        .take(64)
                    {
                        members.insert(id.into(), ty.into());
                    }
                }
            }
            _ => (),
        }
        true
    });
    members
}

pub(super) fn parse(
    text: &str,
    root: Node,
    uri: &str,
    wanted: &BTreeSet<String>,
    project: &str,
) -> Unit {
    let mut unit = Unit::default();
    let mut imports = vec![];
    let mut aliases = HashMap::new();
    for n in children(root) {
        match n.kind() {
            "import_or_export" | "part_directive" => {
                let Some(d) = n.named_child(0).map(|v| match v.kind() {
                    "library_import" => v.named_child(0).unwrap_or(v),
                    "library_export" => v,
                    _ => n,
                }) else {
                    continue;
                };
                let Some(target) = d.child_by_field_name("uri").or_else(|| d.named_child(0)) else {
                    continue;
                };
                if target.kind() == "configurable_uri" && target.named_child_count() != 1 {
                    continue;
                }
                let label = raw(text, target).trim_matches(['\'', '"']);
                let spec = format!(
                    "{} {}",
                    d.kind(),
                    children(d)
                        .filter(|n| n.kind() == "combinator")
                        .map(|v| raw(text, v))
                        .collect::<Vec<_>>()
                        .join(" ")
                );
                if d.kind() == "import_specification" {
                    if label
                        .strip_prefix("package:")
                        .and_then(|s| s.split_once('/'))
                        .is_some_and(|(k, _)| k == project)
                    {
                        imports.push((field(text, d, "alias").unwrap_or(""), label, spec));
                    }
                } else if let Some(link) = resolve_uri(uri, label) {
                    unit.exports.push((link, spec));
                }
            }
            "type_alias" => {
                if let Some(id) = n.named_child(0)
                    && let Some(args) = children(n)
                        .find(|n| n.kind() == "type")
                        .and_then(|t| callback_types(text, t))
                {
                    aliases.insert(raw(text, id), (flow::parameters(text, n), args));
                }
            }
            "class_declaration" => {
                if let Some(name) = field(text, n, "name").filter(|s| wanted.contains(*s)) {
                    unit.symbols.insert(
                        name.into(),
                        External::Class {
                            library: uri.into(),
                            members: class_members(text, n, name),
                        },
                    );
                }
            }
            _ => (),
        }
    }
    for sig in children(root)
        .filter(|n| n.kind() == "function_declaration")
        .filter_map(|n| n.child_by_field_name("signature"))
    {
        let Some(name) = field(text, sig, "name").filter(|s| wanted.contains(*s)) else {
            continue;
        };
        let generics = flow::parameters(text, sig);
        let mut callbacks = Vec::new();
        let Some(args) = children(sig).find(|v| v.kind() == "formal_parameter_list") else {
            continue;
        };
        for (index, p) in children(args)
            .filter(|v| v.kind() == "formal_parameter")
            .take(32)
            .enumerate()
        {
            let Some(t) = children(p).find(|n| n.kind() == "type") else {
                continue;
            };
            let types = if let Some(inline) = callback_types(text, t) {
                inline
            } else {
                let Some(alias) = flow::ty(text, t) else {
                    continue;
                };
                let Some((vars, params)) = aliases.get(alias.0.as_str()) else {
                    continue;
                };
                params
                    .iter()
                    .map(|p| {
                        vars.iter()
                            .position(|v| v == p)
                            .and_then(|i| alias.1.get(i))
                            .map_or(p.clone(), |a| a.0.clone())
                    })
                    .collect()
            };
            let params = types
                .into_iter()
                .map(|param| {
                    if let Some(i) = generics.iter().position(|g| g == &param) {
                        return Parameter::Generic(i);
                    }
                    let (prefix, name) = param.split_once('.').unwrap_or(("", &param));
                    let Some((_, lib, _)) = single(
                        imports
                            .iter()
                            .filter(|(a, _, spec)| *a == prefix && visible(spec, name)),
                    ) else {
                        return Parameter::Unknown;
                    };
                    Parameter::Declared {
                        library: (*lib).to_owned(),
                        name: name.into(),
                    }
                })
                .collect::<Vec<_>>();
            if params.iter().any(|p| *p != Parameter::Unknown) {
                callbacks.push((index, params));
            }
        }
        if !callbacks.is_empty() {
            unit.symbols.insert(
                name.into(),
                External::Function {
                    library: uri.into(),
                    callbacks,
                },
            );
        }
    }
    unit
}
