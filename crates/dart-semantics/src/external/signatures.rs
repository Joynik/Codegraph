//! Extract declarations only. Bodies never become indexed definitions.
use super::*;
use codegraph_model::dart::Input;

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
            "operator_signature" => {
                if let (Some(op), Some(result)) =
                    (field(text, n, "operator"), field(text, n, "return_type"))
                {
                    members.insert(format!("operator {op}"), result.to_owned());
                }
                return false;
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

fn factory_result<'a>(text: &'a str, t: Node) -> Option<&'a str> {
    let fun = t.named_child(0).filter(|n| n.kind() == "function_type")?;
    let list = children(fun).find(|n| n.kind() == "parameter_type_list")?;
    if list.named_child_count() != 0 {
        return None;
    }
    Some(raw(text, children(fun).find(|n| n.kind() == "type")?))
}

pub(super) fn parse(
    text: &str,
    root: Node,
    uri: &str,
    wanted: &BTreeSet<String>,
    project: &str,
) -> Unit {
    let mut unit = Unit::default();
    let local_aliases = flow::aliases(root, text);
    // Keep parents declared in the same file while its AST is resident.
    let classes: HashMap<_, _> = children(root)
        .filter(|c| c.kind() == "class_declaration")
        .filter_map(|c| Some((field(text, c, "name")?, c)))
        .collect();
    let mut inherited = HashSet::new();
    for (&name, &node) in &classes {
        if !wanted.contains(name) {
            continue;
        }
        let mut current = node;
        for _ in 0..12 {
            let Some(base) = current
                .child_by_field_name("superclass")
                .and_then(|s| s.child_by_field_name("type"))
                .and_then(|v| raw(text, v).split('<').next())
            else {
                break;
            };
            let Some(parent) = classes.get(base) else {
                break;
            };
            if !inherited.insert(base) {
                break;
            }
            current = *parent;
        }
    }
    let mut imports = vec![];
    let mut collection_alias = None;
    let mut aliases = HashMap::new();
    let mut factories = HashMap::new();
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
                    if label == "dart:collection" && visible(&spec, "IterableBase") {
                        collection_alias = Some(field(text, d, "alias").unwrap_or(""));
                    }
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
                    let vars = flow::parameters(text, n);
                    if args.is_empty()
                        && let Some(out) = children(n)
                            .find(|c| c.kind() == "type")
                            .and_then(|t| factory_result(text, t))
                        && let Some(i) = vars.iter().position(|v| v == out)
                    {
                        factories.insert(raw(text, id), i);
                    }
                    aliases.insert(raw(text, id), (vars, args));
                }
            }
            "class_declaration" => {
                if let Some(name) =
                    field(text, n, "name").filter(|s| wanted.contains(*s) || inherited.contains(*s))
                {
                    let members = class_members(text, n, name);
                    let parameters = flow::parameters(text, n);
                    let base = n
                        .child_by_field_name("superclass")
                        .and_then(|s| s.child_by_field_name("type"))
                        .and_then(|v| flow::ty(text, v))
                        .map(|ty| codegraph_model::dart::Mixin {
                            name: if collection_alias.is_some_and(|a| {
                                ty.0.split_once('.').unwrap_or(("", &ty.0)) == (a, "IterableBase")
                            }) {
                                "Iterable".to_owned()
                            } else {
                                ty.0
                            },
                            arguments: ty
                                .1
                                .into_iter()
                                .map(|a| if a.1.is_empty() { a.0 } else { String::new() })
                                .collect(),
                        });
                    let mut callbacks = BTreeMap::new();
                    if !parameters.is_empty()
                        && let Some(body) = n.child_by_field_name("body")
                    {
                        codegraph_syntax::walk_pruned(body, |sig| {
                            if sig.kind() == "function_body" || sig.kind() == "function_expression"
                            {
                                return false;
                            }
                            if sig.kind() == "function_signature" {
                                if let Some(method) = field(text, sig, "name")
                                    && let Some(params) = sig.child_by_field_name("parameters")
                                {
                                    let named = callbacks::declared(text, params, &local_aliases);
                                    if !named.is_empty() {
                                        callbacks.insert(
                                            method.to_owned(),
                                            named
                                                .into_iter()
                                                .map(|(k, v)| {
                                                    (
                                                        k,
                                                        v.into_iter()
                                                            .map(|t| {
                                                                if t.1.is_empty() {
                                                                    t.0
                                                                } else {
                                                                    String::new()
                                                                }
                                                            })
                                                            .collect(),
                                                    )
                                                })
                                                .collect(),
                                        );
                                    }
                                }
                                return false;
                            }
                            true
                        });
                    }
                    unit.symbols.insert(
                        name.into(),
                        External::Class {
                            library: uri.into(),
                            members,
                            parameters,
                            base,
                            callbacks,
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
        let mut inputs = HashMap::<String, Vec<Input>>::new();
        for (i, p) in children(args)
            .filter(|p| p.kind() == "formal_parameter")
            .take(8)
            .enumerate()
        {
            let Some(t) = children(p).find(|c| c.kind() == "type") else {
                continue;
            };
            let (name, input) = if let Some(ret) = factory_result(text, t) {
                (ret.to_owned(), Input::Factory(i))
            } else if let Some(ty) = flow::ty(text, t) {
                if let Some(arg) = factories.get(ty.0.as_str()).and_then(|&j| ty.1.get(j)) {
                    (arg.0.clone(), Input::Factory(i))
                } else if ty.1.is_empty() {
                    (ty.0, Input::Value(i))
                } else {
                    continue;
                }
            } else {
                continue;
            };
            if generics.contains(&name) {
                inputs.entry(name).or_default().push(input);
            }
        }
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
                        return Parameter::Generic {
                            index: i,
                            inputs: inputs.get(&param).cloned().unwrap_or_default(),
                        };
                    }
                    let (prefix, name) = param.split_once('.').unwrap_or(("", &param));
                    if prefix.is_empty()
                        && matches!(unit.symbols.get(name), Some(External::Class { .. }))
                    {
                        return Parameter::Declared {
                            library: uri.to_owned(),
                            name: name.to_owned(),
                        };
                    }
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
