//! Declaration signatures and type expressions for the shared inference engine.
use super::*;

pub(super) fn ty(text: &str, n: Node, depth: u8) -> Ty {
    if depth > 12 || n.end_byte() - n.start_byte() > 1024 {
        return Ty::default();
    }
    let nested = |node| ty(text, node, depth + 1);
    match n.kind() {
        "type_identifier" | "scoped_type_identifier" | "primitive_type" => Ty::named(raw(text, n)),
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
        "abstract_type" => {
            let Some(bound) = n.child_by_field_name("trait") else {
                return Ty::default();
            };
            if bound.kind() == "function_type"
                && let Some(result) = bound.child_by_field_name("return_type")
            {
                return Ty("<closure>".into(), vec![nested(result)], 0);
            }
            if field(text, bound, "type") != Some("Iterator") {
                return Ty::default();
            }
            let item = bound
                .child_by_field_name("type_arguments")
                .into_iter()
                .flat_map(children)
                .find(|v| v.kind() == "type_binding" && field(text, *v, "name") == Some("Item"))
                .and_then(|v| v.child_by_field_name("type"));
            Ty("<iter>".into(), item.map(nested).into_iter().collect(), 0)
        }
        "tuple_type" => Ty(
            "()".into(),
            children(n).into_iter().map(nested).collect(),
            0,
        ),
        _ => Ty::default(),
    }
}
fn variables(text: &str, n: Node) -> Vec<String> {
    n.child_by_field_name("type_parameters")
        .into_iter()
        .flat_map(children)
        .filter(|t| t.kind() == "type_parameter")
        .filter_map(|t| field(text, t, "name").map(str::to_owned))
        .collect()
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
                Some("std::ops::Deref" | "core::ops::Deref")
            )
            && let Some(owner) = field(text, parent, "type")
            && let Some(target) = n.child_by_field_name("type")
        {
            self.facts
                .field_bases
                .insert(owner.into(), ty(text, target, 0));
        }
        if n.kind() == "type_item"
            && n.parent().is_some_and(|p| p.kind() == "source_file")
            && let (Some(name), Some(value)) =
                (field(text, n, "name"), n.child_by_field_name("type"))
        {
            if let Some(params) = n.child_by_field_name("type_parameters") {
                let vars = variables(text, n);
                if vars.len() != params.named_child_count() {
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
        let owner = parent
            .and_then(|p| {
                p.child_by_field_name("type")
                    .or_else(|| p.child_by_field_name("name"))
            })
            .map(|t| ty(text, t, 0));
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
            && base.1.len() == owner_generics.len()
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
                    && t.kind() == "abstract_type"
                    && let Some(bound) = t.child_by_field_name("trait")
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
        let Some(output) = n.child_by_field_name("return_type") else {
            return;
        };
        let mut sig = Signature {
            output: ty(text, output, 0),
            owner,
            generics: variables(text, n),
            owner_generics,
            ..Default::default()
        };
        if !sig.generics.is_empty() || !sig.owner_generics.is_empty() {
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
        self.facts.returns.insert(index, sig);
    }
}
