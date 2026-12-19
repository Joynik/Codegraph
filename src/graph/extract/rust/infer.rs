//! Lower only expressions needed by a method receiver. Cache each initializer
//! once per syntax tree, sharing it across uses and destructured bindings.
use super::*;
use crate::graph::inference::{Expr, Facts, Key, Signature, Ty};

fn children(n: Node) -> Vec<Node> {
    let mut cursor = n.walk();
    n.named_children(&mut cursor)
        .filter(|c| !c.is_extra() && c.kind() != "lifetime")
        .collect()
}

fn ty(text: &str, n: Node, depth: u8) -> Ty {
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
#[derive(Default)]
pub(crate) struct Builder {
    pub facts: Facts,
    cache: HashMap<usize, Option<Key>>,
}

impl Builder {
    pub fn declaration(&mut self, text: &str, n: Node, index: usize) {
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
            let mut fields = BTreeMap::new();
            for f in children(body) {
                if f.kind() == "field_declaration"
                    && let Some(name) = field(text, f, "name")
                    && let Some(t) = f.child_by_field_name("type")
                {
                    fields.insert(name.to_owned(), ty(text, t, 0));
                }
            }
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
            && !owner_generics.is_empty()
            && base.1.len() == owner_generics.len()
            && base
                .1
                .iter()
                .zip(&owner_generics)
                .all(|(arg, var)| arg.0 == *var && arg.1.is_empty())
        {
            self.facts.generic_owners.insert(index, base.0.clone());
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

    pub fn receiver<'t>(
        &mut self,
        text: &str,
        n: Node<'t>,
        blocks: &mut BlockBindings<'t>,
    ) -> Option<Key> {
        let value = if n.kind() == "identifier" {
            let dot = n.prev_sibling().filter(|s| s.kind() == ".")?;
            let obj = dot.prev_sibling().filter(|s| s.kind() == "identifier")?;
            if obj
                .prev_sibling()
                .is_some_and(|p| matches!(p.kind(), "." | "::"))
            {
                return None;
            }
            obj
        } else {
            let mut fun = n.child_by_field_name("function")?;
            if fun.kind() == "generic_function" {
                fun = fun.child_by_field_name("function")?;
            }
            if fun.kind() != "field_expression" {
                return None;
            }
            fun.child_by_field_name("value")?
        };
        self.expression(text, value, blocks, 0)
    }
    fn expression<'t>(
        &mut self,
        text: &str,
        n: Node<'t>,
        blocks: &mut BlockBindings<'t>,
        depth: u8,
    ) -> Option<Key> {
        if depth >= 24 {
            return None;
        }
        if let Some(key) = self.cache.get(&n.id()) {
            return *key;
        }
        let key = self.lower(text, n, blocks, depth + 1);
        self.cache.insert(n.id(), key);
        key
    }
    fn lower<'t>(
        &mut self,
        text: &str,
        n: Node<'t>,
        blocks: &mut BlockBindings<'t>,
        depth: u8,
    ) -> Option<Key> {
        let mut expr = |v| self.expression(text, v, blocks, depth);
        let fact = match n.kind() {
            "identifier" => return self.binding(text, n, blocks, depth),
            "self" => Expr::Known(Ty::named("Self")),
            "struct_expression" => Expr::Known(ty(text, n.child_by_field_name("name")?, 0)),
            "reference_expression" => return expr(n.child_by_field_name("value")?),
            "parenthesized_expression" | "await_expression" => return expr(n.named_child(0)?),
            "try_expression" => Expr::Propagate(expr(n.named_child(0)?)?),
            "field_expression" => Expr::Field(
                expr(n.child_by_field_name("value")?)?,
                field(text, n, "field")?.into(),
            ),
            "tuple_expression" => {
                Expr::Tuple(children(n).into_iter().map(expr).collect::<Option<_>>()?)
            }
            "call_expression" => {
                let mut fun = n.child_by_field_name("function")?;
                let mut types = vec![];
                if fun.kind() == "generic_function" {
                    types = children(fun.child_by_field_name("type_arguments")?)
                        .into_iter()
                        .map(|t| ty(text, t, 0))
                        .collect();
                    fun = fun.child_by_field_name("function")?;
                }
                let (id, object) = match fun.kind() {
                    "field_expression" => (
                        fun.child_by_field_name("field")?,
                        expr(fun.child_by_field_name("value")?),
                    ),
                    "scoped_identifier" => (fun.child_by_field_name("name")?, None),
                    "identifier" => (fun, None),
                    _ => return None,
                };
                let args = children(n.child_by_field_name("arguments")?)
                    .into_iter()
                    .take(8)
                    .map(expr)
                    .collect();
                Expr::Invoke {
                    site: coordinates(text, id),
                    object,
                    args,
                    types,
                }
            }
            _ => return None,
        };
        self.facts.push(fact)
    }

    fn binding<'t>(
        &mut self,
        text: &str,
        n: Node<'t>,
        blocks: &mut BlockBindings<'t>,
        depth: u8,
    ) -> Option<Key> {
        let name = raw(text, n);
        for scope in ancestors(n) {
            match scope.kind() {
                "block" => {
                    let decl = block_bindings(scope, blocks)
                        .iter()
                        .rev()
                        .copied()
                        .find(|s| {
                            s.kind() == "let_declaration"
                                && s.end_byte() <= n.start_byte()
                                && s.child_by_field_name("pattern")
                                    .is_some_and(|p| parameter_binds(text, p, name))
                        });
                    if let Some(decl) = decl {
                        let pat = decl.child_by_field_name("pattern")?;
                        let key = if let Some(t) = decl.child_by_field_name("type") {
                            self.facts.push(Expr::Known(ty(text, t, 0)))?
                        } else {
                            self.expression(
                                text,
                                decl.child_by_field_name("value")?,
                                blocks,
                                depth,
                            )?
                        };
                        if raw(text, pat) == name {
                            return Some(key);
                        }
                        if pat.kind() != "tuple_pattern" {
                            return None;
                        }
                        // Underscores are anonymous nodes, but still take a tuple slot.
                        let mut cursor = pat.walk();
                        let parts: Vec<_> = pat
                            .children(&mut cursor)
                            .filter(|p| !p.is_extra() && (p.is_named() || p.kind() == "_"))
                            .collect();
                        if parts.iter().any(|p| p.kind() == "remaining_field_pattern") {
                            return None;
                        }
                        let i = parts.iter().position(|p| {
                            raw(text, *p).strip_prefix("mut ").unwrap_or(raw(text, *p)) == name
                        })?;
                        return self.facts.push(Expr::Element(key, i, parts.len()));
                    }
                }
                "function_item" => {
                    let params = scope.child_by_field_name("parameters")?;
                    let Some(param) = children(params)
                        .into_iter()
                        .find(|p| field(text, *p, "pattern") == Some(name))
                    else {
                        if name.starts_with(char::is_uppercase)
                            && !children(params)
                                .into_iter()
                                .any(|p| parameter_binds(text, p, name))
                        {
                            return self.facts.push(Expr::Unit(name.to_owned()));
                        }
                        return None;
                    };
                    let t = param.child_by_field_name("type")?;
                    let mut value = ty(text, t, 0);
                    if let Some(params) = scope.child_by_field_name("type_parameters")
                        && let Some(var) = children(params)
                            .into_iter()
                            .find(|v| field(text, *v, "name") == Some(value.0.as_str()))
                    {
                        let bounds = children(var.child_by_field_name("bounds")?);
                        let [bound] = bounds.as_slice() else {
                            return None;
                        };
                        value = ty(text, *bound, 0);
                    }
                    return self.facts.push(Expr::Known(value));
                }
                "for_expression" | "match_arm"
                    if scope
                        .child_by_field_name("pattern")
                        .is_some_and(|p| parameter_binds(text, p, name)) =>
                {
                    return None;
                }
                "closure_expression"
                    if scope
                        .child_by_field_name("parameters")
                        .is_some_and(|p| parameter_binds(text, p, name)) =>
                {
                    return None;
                }
                "if_expression" | "while_expression" => {
                    let condition = scope.child_by_field_name("condition")?;
                    if scope
                        .child_by_field_name("alternative")
                        .is_some_and(|a| n.start_byte() >= a.start_byte())
                    {
                        continue;
                    }
                    let clauses = if condition.kind() == "let_chain" {
                        children(condition)
                    } else {
                        vec![condition]
                    };
                    for clause in clauses
                        .into_iter()
                        .rev()
                        .filter(|c| c.kind() == "let_condition" && c.end_byte() <= n.start_byte())
                    {
                        let pat = clause.child_by_field_name("pattern")?;
                        if !parameter_binds(text, pat, name) {
                            continue;
                        }
                        if pat.kind() != "tuple_struct_pattern"
                            || !matches!(field(text, pat, "type"), Some("Some" | "Ok"))
                            || pat.named_child_count() != 2
                            || raw(text, pat.named_child(1)?) != name
                        {
                            return None;
                        }
                        let key = self.expression(
                            text,
                            clause.child_by_field_name("value")?,
                            blocks,
                            depth,
                        )?;
                        return self.facts.push(Expr::Propagate(key));
                    }
                }
                _ => {}
            }
        }
        None
    }
}
