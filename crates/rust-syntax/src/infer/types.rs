//! Declaration signatures and type expressions for the shared inference engine.
use super::*;

pub(super) fn ty(text: &str, n: Node, depth: u8) -> Ty {
    if depth > 12 || n.end_byte() - n.start_byte() > 1024 {
        return Ty::default();
    }
    let nested = |node| ty(text, node, depth + 1);
    match n.kind() {
        "integer_literal"
        | "identifier"
        | "type_identifier"
        | "scoped_type_identifier"
        | "primitive_type" => Ty::named(raw(text, n)),
        "reference_type" | "dynamic_type" => n
            .child_by_field_name(if n.kind() == "dynamic_type" {
                "trait"
            } else {
                "type"
            })
            .map(nested)
            .unwrap_or_default(),
        "generic_type" | "generic_type_with_turbofish" => {
            let Some(args) = n.child_by_field_name("type_arguments") else {
                return Ty::default();
            };
            Ty(
                field(text, n, "type").unwrap_or_default().into(),
                children(args).into_iter().map(nested).collect(),
                0,
            )
        }
        "array_type" => Ty(
            "[]".into(),
            n.child_by_field_name("element")
                .map(nested)
                .into_iter()
                .collect(),
            0,
        ),
        "bounded_type" => n.named_child(0).map(nested).unwrap_or_default(),
        "abstract_type" => {
            let Some(bound) = n.child_by_field_name("trait") else {
                return Ty::default();
            };
            if bound.kind() == "function_type"
                && let Some(result) = bound.child_by_field_name("return_type")
            {
                return Ty("<closure>".into(), vec![nested(result)], 0);
            }
            if !matches!(
                field(text, bound, "type"),
                Some("Iterator" | "DoubleEndedIterator" | "ExactSizeIterator" | "IntoIterator")
            ) {
                return nested(bound);
            }
            let item = bound
                .child_by_field_name("type_arguments")
                .into_iter()
                .flat_map(children)
                .find(|v| v.kind() == "type_binding" && field(text, *v, "name") == Some("Item"))
                .and_then(|v| v.child_by_field_name("type"));
            Ty(
                if field(text, bound, "type") == Some("IntoIterator") {
                    "<into_iter>"
                } else {
                    "<iter>"
                }
                .into(),
                item.map(nested).into_iter().collect(),
                0,
            )
        }
        "tuple_type" => Ty(
            "()".into(),
            children(n).into_iter().map(nested).collect(),
            0,
        ),
        _ => Ty::default(),
    }
}
pub(super) fn constraint<'a>(text: &str, scope: Node<'a>, name: &str) -> Option<Node<'a>> {
    let parameters = scope.child_by_field_name("type_parameters")?;
    let param = children(parameters)
        .into_iter()
        .find(|p| field(text, *p, "name") == Some(name))?;
    let direct = param
        .child_by_field_name("bounds")
        .into_iter()
        .flat_map(children);
    let predicates = children(scope)
        .into_iter()
        .filter(|n| n.kind() == "where_clause")
        .flat_map(children)
        .filter(|n| field(text, *n, "left") == Some(name))
        .filter_map(|n| n.child_by_field_name("bounds"))
        .flat_map(children);
    single(direct.chain(predicates).filter(|n| {
        !matches!(
            raw(text, *n),
            "Send" | "Sync" | "Sized" | "?Sized" | "Unpin"
        )
    }))
}

pub(super) fn bound_type(text: &str, bound: Node) -> Ty {
    if let Some(name @ ("Iterator" | "IntoIterator" | "DoubleEndedIterator" | "ExactSizeIterator")) =
        field(text, bound, "type")
        && let Some(item) = associated_binding(text, bound, "Item")
    {
        return Ty(
            if name == "IntoIterator" {
                "<into_iter>"
            } else {
                "<iter>"
            }
            .into(),
            vec![item],
            0,
        );
    }
    ty(text, bound, 0)
}

fn associated_binding(text: &str, bound: Node, name: &str) -> Option<Ty> {
    let args = bound.child_by_field_name("type_arguments")?;
    let binding = single(
        children(args)
            .into_iter()
            .filter(|n| n.kind() == "type_binding" && field(text, *n, "name") == Some(name)),
    )?;
    Some(ty(text, binding.child_by_field_name("type")?, 0))
}

fn expand_output(text: &str, function: Node, parent: Option<Node>, output: &mut Ty) {
    if let Some((base, name)) = output.0.split_once("::") {
        let replacement = if base == "Self" {
            parent
                .and_then(|p| p.child_by_field_name("body"))
                .and_then(|body| {
                    single(
                        children(body)
                            .into_iter()
                            .filter(|item| {
                                item.kind() == "type_item"
                                    && field(text, *item, "name") == Some(name)
                            })
                            .filter_map(|item| item.child_by_field_name("type")),
                    )
                })
                .map(|v| ty(text, v, 0))
        } else {
            constraint(text, function, base).and_then(|b| associated_binding(text, b, name))
        };
        if let Some(value) = replacement {
            *output = value;
            return;
        }
    }
    for arg in &mut output.1 {
        expand_output(text, function, parent, arg)
    }
}
fn callback<'a>(text: &str, n: Node<'a>, t: Node<'a>) -> Option<Node<'a>> {
    match t.kind() {
        "abstract_type" | "dynamic_type" => t.child_by_field_name("trait"),
        "reference_type" => callback(text, n, t.child_by_field_name("type")?),
        "type_identifier" => constraint(text, n, raw(text, t)),
        "function_type" => Some(t),
        _ => None,
    }
}
fn variables(text: &str, n: Node) -> Vec<String> {
    n.child_by_field_name("type_parameters")
        .into_iter()
        .flat_map(children)
        .filter(|t| matches!(t.kind(), "type_parameter" | "const_parameter"))
        .filter_map(|t| field(text, t, "name").map(str::to_owned))
        .collect()
}
pub(super) fn references(mut n: Node) -> u8 {
    let mut depth = 0;
    while n.kind() == "reference_type" && depth < 12 {
        depth += 1;
        let Some(inner) = n.child_by_field_name("type") else {
            break;
        };
        n = inner;
    }
    depth
}

pub(super) fn element_refs(text: &str, mut node: Node) -> u8 {
    for _ in 0..12 {
        if node.kind() != "reference_type" {
            break;
        }
        let Some(inner) = node.child_by_field_name("type") else {
            return 0;
        };
        node = inner;
    }
    if matches!(
        field(text, node, "type"),
        Some(
            "std::slice::Iter"
                | "std::slice::IterMut"
                | "core::slice::Iter"
                | "core::slice::IterMut"
        )
    ) {
        return 1;
    }
    let item = match node.kind() {
        "array_type" => node.child_by_field_name("element"),
        "generic_type"
            if matches!(
                field(text, node, "type"),
                Some("Vec" | "Option" | "Result" | "VecDeque" | "Box" | "HashSet" | "BTreeSet")
            ) =>
        {
            node.child_by_field_name("type_arguments")
                .and_then(|v| children(v).first().copied())
        }
        _ => None,
    };
    item.map(references).unwrap_or(0)
}

fn fields_of(text: &str, body: Node) -> BTreeMap<String, Ty> {
    if body.kind() == "ordered_field_declaration_list" {
        let mut cursor = body.walk();
        return body
            .children_by_field_name("type", &mut cursor)
            .enumerate()
            .map(|(i, n)| (i.to_string(), ty(text, n, 0)))
            .collect();
    }
    children(body)
        .into_iter()
        .filter_map(|f| {
            Some((
                field(text, f, "name")?.to_owned(),
                ty(text, f.child_by_field_name("type")?, 0),
            ))
        })
        .collect()
}

impl Builder {
    pub fn declaration(&mut self, text: &str, n: Node, index: usize) {
        if matches!(n.kind(), "struct_item" | "enum_item" | "type_item")
            && let Some(name) = field(text, n, "name")
            && let Some(params) = n.child_by_field_name("type_parameters")
        {
            let entries: Vec<_> = children(params)
                .into_iter()
                .filter(|p| matches!(p.kind(), "type_parameter" | "const_parameter"))
                .filter_map(|p| {
                    let default = p
                        .child_by_field_name("default_type")
                        .or_else(|| p.child_by_field_name("value"))
                        .map(|v| ty(text, v, 0));
                    Some((field(text, p, "name")?.to_owned(), default))
                })
                .collect();
            if entries.iter().any(|(_, t)| t.is_some()) {
                self.facts.defaults.insert(name.into(), entries);
            }
        }
        if n.kind() == "impl_item" {
            if let Some(var) = field(text, n, "type")
                && let Some(contract) = n.child_by_field_name("trait")
                && matches!(
                    contract.kind(),
                    "type_identifier" | "scoped_type_identifier"
                )
                && let Some(bound) = constraint(text, n, var)
                && matches!(bound.kind(), "type_identifier" | "scoped_type_identifier")
                && variables(text, n).len() == 1
                && !raw(text, n).starts_with("impl !")
            {
                self.facts
                    .implications
                    .push((raw(text, bound).into(), raw(text, contract).into()));
            }
            return;
        }
        if n.kind() == "struct_item"
            && let Some(name) = field(text, n, "name")
        {
            for attr in std::iter::successors(n.prev_named_sibling(), |a| a.prev_named_sibling())
                .take_while(|a| a.kind() == "attribute_item")
            {
                if let Some(derived) = raw(text, attr)
                    .strip_prefix("#[derive(")
                    .and_then(|s| s.strip_suffix(")]"))
                    && derived
                        .split(',')
                        .any(|item| matches!(item.trim(), "Parser" | "clap::Parser" | "clap::Args"))
                {
                    self.facts.parsers.push(name.to_owned());
                }
            }
        }
        if n.kind() == "type_item"
            && field(text, n, "name") == Some("Target")
            && let Some(parent) = n.parent().and_then(|p| p.parent())
            && parent.kind() == "impl_item"
            && matches!(
                field(text, parent, "trait"),
                Some("std::ops::Deref" | "core::ops::Deref" | "Deref")
            )
            && let Some(owner) = field(text, parent, "type")
            && let Some(target) = n.child_by_field_name("type")
        {
            self.facts.field_bases.insert(
                owner.split('<').next().unwrap_or(owner).into(),
                ty(text, target, 0),
            );
        }
        if n.kind() == "type_item"
            && n.parent().is_some_and(|p| p.kind() == "source_file")
            && let (Some(name), Some(value)) =
                (field(text, n, "name"), n.child_by_field_name("type"))
        {
            if let Some(params) = n.child_by_field_name("type_parameters") {
                let vars = variables(text, n);
                if children(params).iter().any(|p| {
                    !matches!(
                        p.kind(),
                        "type_parameter" | "lifetime_parameter" | "const_parameter"
                    )
                }) {
                    return;
                }
                self.facts.alias_parameters.insert(name.into(), vars);
            }
            self.facts.aliases.insert(name.into(), ty(text, value, 0));
        }
        if n.kind() == "enum_item"
            && let Some(owner) = field(text, n, "name")
            && let Some(body) = n.child_by_field_name("body")
        {
            let variants = self.facts.variants.entry(owner.into()).or_default();
            variants.parameters = variables(text, n);
            for v in children(body) {
                if let (Some(case), Some(fields)) =
                    (field(text, v, "name"), v.child_by_field_name("body"))
                {
                    let values = fields_of(text, fields);
                    let mut cursor = fields.walk();
                    for (pos, node) in fields
                        .children_by_field_name("type", &mut cursor)
                        .enumerate()
                    {
                        let depth = references(node);
                        if depth > 0 {
                            variants
                                .borrowed
                                .entry(case.into())
                                .or_default()
                                .insert(pos.to_string(), depth);
                        }
                    }
                    for field_node in children(fields) {
                        if let Some(name) = field(text, field_node, "name")
                            && let Some(t) = field_node.child_by_field_name("type")
                            && references(t) > 0
                        {
                            variants
                                .borrowed
                                .entry(case.into())
                                .or_default()
                                .insert(name.into(), references(t));
                        }
                    }
                    variants.cases.insert(case.into(), values);
                }
            }
        }
        if n.kind() == "struct_item"
            && n.child_by_field_name("body").is_none()
            && let Some(name) = field(text, n, "name")
        {
            self.facts.units.push(name.to_owned());
        }
        if n.kind() == "struct_item"
            && let Some(owner) = field(text, n, "name")
            && let Some(body) = n.child_by_field_name("body")
        {
            if body.kind() == "ordered_field_declaration_list" {
                self.facts.constructors.push(owner.into());
            }
            for field_node in children(body) {
                if let Some(name) = field(text, field_node, "name")
                    && let Some(t) = field_node.child_by_field_name("type")
                    && let refs = element_refs(text, t)
                    && refs > 0
                {
                    self.facts
                        .field_element_refs
                        .entry(owner.into())
                        .or_default()
                        .insert(name.into(), refs);
                }
                if let Some(name) = field(text, field_node, "name")
                    && let Some(t) = field_node.child_by_field_name("type")
                    && references(t) > 0
                {
                    self.facts
                        .borrowed_fields
                        .entry(owner.into())
                        .or_default()
                        .insert(name.into(), references(t));
                }
            }
            let fields = fields_of(text, body);
            self.facts
                .fields
                .insert(owner.to_owned(), (variables(text, n), fields));
        }
        if n.kind() != "function_item" {
            return;
        }
        let parent = n
            .parent()
            .and_then(|p| p.parent())
            .filter(|p| matches!(p.kind(), "impl_item" | "trait_item"));
        if matches!(field(text, n, "name"), Some("from" | "try_from"))
            && let Some(contract) = parent.and_then(|p| p.child_by_field_name("trait"))
        {
            let contract = ty(text, contract, 0);
            if matches!(
                (contract.head(), field(text, n, "name")),
                ("From", Some("from")) | ("TryFrom", Some("try_from"))
            ) && let [input] = contract.1.as_slice()
                && !input.0.is_empty()
            {
                self.facts.conversion_inputs.insert(index, input.clone());
            }
        }
        let owner = parent
            .and_then(|p| {
                p.child_by_field_name("type")
                    .or_else(|| p.child_by_field_name("name"))
            })
            .map(|t| ty(text, t, 0));
        if let Some(scope) = parent
            && let Some(receiver) = scope.child_by_field_name("type")
            && receiver.kind() == "reference_type"
            && !raw(text, receiver).contains("mut ")
            && let Some(var) = field(text, receiver, "type")
            && let Some(bound) = constraint(text, scope, var)
            && let Some(contract) = field(text, scope, "trait")
            && raw(text, bound) == contract
            && n.child_by_field_name("parameters")
                .and_then(|v| v.named_child(0))
                .is_some_and(|v| raw(text, v) == "&self")
            && variables(text, scope).iter().any(|v| v == var)
        {
            self.facts
                .reference_impls
                .insert(index, contract.split('<').next().unwrap_or(contract).into());
        }
        let owner_generics = parent.map(|p| variables(text, p)).unwrap_or_default();
        if let Some(base) = &owner
            && (!owner_generics.is_empty()
                || parent
                    .and_then(|p| p.child_by_field_name("type"))
                    .is_some_and(|t| {
                        t.kind() == "generic_type"
                            && t.child_by_field_name("type_arguments")
                                .is_some_and(|args| children(args).is_empty())
                    }))
            && (base.1.len() == owner_generics.len()
                || base.1.is_empty()
                    && parent
                        .and_then(|p| p.child_by_field_name("type"))
                        .is_some_and(|t| t.kind() == "generic_type"))
            && base
                .1
                .iter()
                .zip(&owner_generics)
                .all(|(arg, var)| arg.0 == *var && arg.1.is_empty())
        {
            self.facts.generic_owners.insert(index, base.0.clone());
        }
        if let Some(params) = n.child_by_field_name("parameters") {
            for (arg, p) in children(params)
                .into_iter()
                .filter(|p| p.kind() == "parameter")
                .enumerate()
            {
                if let Some(t) = p.child_by_field_name("type")
                    && let Some(bound) = callback(text, n, t)
                    && bound.kind() == "function_type"
                    && let Some(inputs) = bound.child_by_field_name("parameters")
                {
                    self.facts.callbacks.entry(index).or_default().insert(
                        arg,
                        children(inputs)
                            .into_iter()
                            .map(|t| ty(text, t, 0))
                            .collect(),
                    );
                }
            }
        }
        if field(text, n, "name") == Some("into_iter")
            && let Some(scope) = parent
            && matches!(
                field(text, scope, "trait"),
                Some("IntoIterator" | "std::iter::IntoIterator" | "core::iter::IntoIterator")
            )
            && let Some(receiver) = scope.child_by_field_name("type")
            && !raw(text, receiver).contains("mut ")
            && let Some(item) = children(scope.child_by_field_name("body").unwrap_or(scope))
                .into_iter()
                .find(|v| v.kind() == "type_item" && field(text, *v, "name") == Some("Item"))
                .and_then(|v| v.child_by_field_name("type"))
        {
            let items = if receiver.kind() == "reference_type" {
                &mut self.facts.iterator_items
            } else {
                &mut self.facts.owned_items
            };
            items.insert(index, (ty(text, item, 0), references(item)));
        }
        let mut result = n
            .child_by_field_name("return_type")
            .map(|t| ty(text, t, 0))
            .unwrap_or_default();
        expand_output(text, n, parent, &mut result);
        if let Some(base) = &owner
            && !base.1.is_empty()
            && !base.0.is_empty()
            && !self.facts.generic_owners.contains_key(&index)
        {
            self.facts.specializations.insert(index, base.clone());
        }
        let mut sig = Signature {
            nested_item_refs: n.child_by_field_name("return_type").and_then(|node| {
                if !matches!(field(text, node, "type"), Some("Option" | "Result")) {
                    return None;
                }
                let payload = node.child_by_field_name("type_arguments")?.named_child(0)?;
                Some(element_refs(text, payload)).filter(|n| *n > 0)
            }),
            item_refs: n
                .child_by_field_name("return_type")
                .and_then(|mut node| {
                    let refs = element_refs(text, node);
                    if refs > 0 {
                        return Some(refs);
                    }
                    if node.kind() == "bounded_type" {
                        node = node.named_child(0)?;
                    }
                    let bound = node.child_by_field_name("trait")?;
                    if !matches!(
                        field(text, bound, "type"),
                        Some(
                            "Iterator"
                                | "DoubleEndedIterator"
                                | "ExactSizeIterator"
                                | "IntoIterator"
                        )
                    ) {
                        return None;
                    }
                    let item = children(bound.child_by_field_name("type_arguments")?)
                        .into_iter()
                        .find(|p| field(text, *p, "name") == Some("Item"))?;
                    Some(references(item.child_by_field_name("type")?))
                })
                .unwrap_or(0),
            item_parameter: parent.and_then(|scope| {
                let var = field(text, scope, "type")?;
                let bound = constraint(text, scope, var)?;
                if field(text, bound, "type") != Some("Iterator") {
                    return None;
                }
                let item = associated_binding(text, bound, "Item")?;
                if !owner_generics.contains(&item.0) || !item.1.is_empty() {
                    return None;
                }
                Some(item.0)
            }),
            output: result,
            owner,
            generics: variables(text, n),
            owner_generics,
            by_value: n
                .child_by_field_name("parameters")
                .and_then(|p| p.named_child(0))
                .is_some_and(|v| matches!(raw(text, v), "self" | "mut self")),
            ..Default::default()
        };
        if n.child_by_field_name("parameters").is_some() {
            sig.parameters = n
                .child_by_field_name("parameters")
                .into_iter()
                .flat_map(children)
                .filter(|p| p.kind() == "parameter")
                .map(|p| {
                    p.child_by_field_name("type")
                        .map(|t| ty(text, t, 0))
                        .unwrap_or_default()
                })
                .collect();
        }
        if !sig.output.0.is_empty() || !sig.parameters.is_empty() {
            self.facts.returns.insert(index, sig);
        }
    }
}
