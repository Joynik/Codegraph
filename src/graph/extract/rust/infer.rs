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

mod types;
use types::ty;
fn local_binding<'t>(
    text: &str,
    n: Node<'t>,
    name: &str,
    blocks: &mut BlockBindings<'t>,
) -> Option<Node<'t>> {
    for scope in ancestors(n).take_while(|s| s.kind() != "function_item") {
        if ["parameters", "pattern", "condition"].iter().any(|f| {
            scope
                .child_by_field_name(f)
                .is_some_and(|p| parameter_binds(text, p, name))
        }) {
            return None;
        }
        if scope.kind() == "block"
            && let Some(decl) = block_bindings(scope, blocks)
                .iter()
                .rev()
                .copied()
                .find(|d| {
                    d.end_byte() <= n.start_byte()
                        && d.child_by_field_name("pattern")
                            .is_some_and(|p| parameter_binds(text, p, name))
                })
        {
            return (field(text, decl, "pattern") == Some(name)).then_some(decl);
        }
    }
    None
}

#[derive(Default)]
pub(crate) struct Builder {
    pub facts: Facts,
    inserts: HashMap<usize, Option<Vec<Key>>>,
    cache: HashMap<usize, Option<Key>>,
}

impl Builder {
    // Track writes only to the original lexical binding of a fresh collection.
    pub fn observe_insert<'t>(
        &mut self,
        text: &str,
        n: Node<'t>,
        blocks: &mut BlockBindings<'t>,
    ) -> Option<()> {
        let fun = n.child_by_field_name("function")?;
        let method = field(text, fun, "field")?;
        let mut obj = fun.child_by_field_name("value")?;
        if method == "or_insert_with" {
            let access = obj.child_by_field_name("function")?;
            if field(text, access, "field") != Some("entry") {
                return None;
            }
            obj = access.child_by_field_name("value")?;
        }
        if obj.kind() != "identifier" {
            return None;
        }
        let name = raw(text, obj);
        let decl = local_binding(text, n, name, blocks)?;
        let init = decl.child_by_field_name("value")?;
        if init.kind() != "call_expression" {
            return None;
        }
        let offset = match (field(text, init, "function")?, method) {
            ("Vec::new", "push") => 0,
            ("HashMap::new" | "BTreeMap::new", "insert") => 1,
            ("HashMap::new" | "BTreeMap::new", "or_insert_with") => 0,
            _ => return None,
        };
        let arg = n.child_by_field_name("arguments")?.named_child(offset)?;
        let key = if method == "or_insert_with" && arg.kind() == "closure_expression" {
            self.closure_result(text, arg, blocks, 0)
        } else if method == "or_insert_with" {
            None
        } else {
            self.expression(text, arg, blocks, 0)
        };
        let pushes = self
            .inserts
            .entry(decl.id())
            .or_insert_with(|| Some(vec![]));
        match (pushes.as_mut(), key) {
            (Some(keys), Some(k)) if keys.len() < 16 => keys.push(k),
            _ => *pushes = None,
        }
        Some(())
    }
    pub fn receiver<'t>(
        &mut self,
        text: &str,
        n: Node<'t>,
        blocks: &mut BlockBindings<'t>,
    ) -> Option<Key> {
        let value = if n.kind() == "identifier" {
            let dot = n.prev_sibling().filter(|s| s.kind() == ".")?;
            let obj = dot.prev_sibling()?;
            if obj.kind() == "token_tree" {
                return self.macro_chain(text, obj, blocks, 0);
            }
            let mut base = obj;
            let mut fields = vec![];
            while base.kind() == "identifier"
                && base.prev_sibling().is_some_and(|p| p.kind() == ".")
            {
                if fields.len() >= 12 {
                    return None;
                }
                fields.push(raw(text, base).to_owned());
                base = base.prev_sibling()?.prev_sibling()?;
            }
            if !matches!(base.kind(), "identifier" | "self")
                || base.prev_sibling().is_some_and(|p| p.kind() == "::")
            {
                return None;
            }
            let mut key = self.expression(text, base, blocks, 0)?;
            for field in fields.into_iter().rev() {
                key = self.facts.push(Expr::Field(key, field))?;
            }
            return Some(key);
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
    // A token tree preserves delimiters but has no call_expression nodes.
    // Follow complete calls in approved expression macros, never arbitrary tokens.
    fn macro_chain<'t>(
        &mut self,
        text: &str,
        args: Node<'t>,
        blocks: &mut BlockBindings<'t>,
        depth: u8,
    ) -> Option<Key> {
        if depth >= 16 || !raw(text, args).starts_with('(') {
            return None;
        }
        let id = args.prev_sibling().filter(|n| n.kind() == "identifier")?;
        let object = if let Some(dot) = id.prev_sibling().filter(|n| n.kind() == ".") {
            let prev = dot.prev_sibling()?;
            Some(match prev.kind() {
                "token_tree" => self.macro_chain(text, prev, blocks, depth + 1)?,
                "identifier"
                    if !prev
                        .prev_sibling()
                        .is_some_and(|p| matches!(p.kind(), "." | "::")) =>
                {
                    self.expression(text, prev, blocks, 0)?
                }
                _ => return None,
            })
        } else {
            None
        };
        self.facts.push(Expr::Invoke {
            site: coordinates(text, id),
            object,
            args: vec![],
            types: vec![],
        })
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
        self.cache.insert(n.id(), None);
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
            "expression_statement" if !raw(text, n).trim_end().ends_with(';') => {
                return expr(n.named_child(0)?);
            }
            "block" | "else_clause" => return expr(*children(n).last()?),
            "match_expression" => {
                let arms = children(n.child_by_field_name("body")?);
                if arms.len() > 8 {
                    return None;
                }
                let mut values = arms
                    .into_iter()
                    .filter_map(|a| a.child_by_field_name("value"))
                    .filter(|v| {
                        !matches!(
                            v.kind(),
                            "return_expression" | "continue_expression" | "break_expression"
                        )
                    })
                    .map(expr);
                let mut result = values.next()??;
                let rest = values.collect::<Option<Vec<_>>>()?;
                for k in rest {
                    result = self.facts.push(Expr::Join(result, k))?
                }
                return Some(result);
            }
            "if_expression" => {
                let a = n.child_by_field_name("consequence")?;
                let b = n.child_by_field_name("alternative")?.named_child(0)?;
                let tail = |v: Node| {
                    v.kind() == "block"
                        && children(v).last().is_some_and(|x| raw(text, *x) == "None")
                };
                if tail(a) || tail(b) {
                    let key = expr(if tail(a) { b } else { a })?;
                    Expr::Project(key, "optional_branch".into())
                } else {
                    Expr::Join(expr(a)?, expr(b)?)
                }
            }
            "binary_expression"
                if matches!(
                    field(text, n, "operator"),
                    Some("==" | "!=" | "<" | ">" | "<=" | ">=" | "&&" | "||")
                ) =>
            {
                Expr::Known(Ty::named("bool"))
            }
            "identifier" => return self.binding(text, n, blocks, depth),
            "self" => Expr::Known(Ty::named("Self")),
            "struct_expression" => Expr::Known(ty(text, n.child_by_field_name("name")?, 0)),
            "reference_expression" => return expr(n.child_by_field_name("value")?),
            "parenthesized_expression" | "await_expression" => return expr(n.named_child(0)?),
            "unary_expression" if raw(text, n).starts_with('!') => {
                Expr::Project(expr(n.named_child(0)?)?, "not".into())
            }
            "try_expression" => Expr::Propagate(expr(n.named_child(0)?)?),
            "index_expression" => Expr::Project(
                expr(n.named_child(0)?)?,
                if n.named_child(1)?.kind() == "range_expression" {
                    "slice"
                } else {
                    "index"
                }
                .into(),
            ),
            "field_expression" => Expr::Field(
                expr(n.child_by_field_name("value")?)?,
                field(text, n, "field")?.into(),
            ),
            "array_expression"
                if n.named_child_count() <= 16 && n.child_by_field_name("length").is_none() =>
            {
                Expr::Sequence(
                    "[]".into(),
                    children(n).into_iter().map(expr).collect::<Option<_>>()?,
                )
            }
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

                if fun.kind() == "identifier" && raw(text, fun) == "Self" {
                    return self.facts.push(Expr::Known(Ty::named("Self")));
                }
                if fun.kind() == "identifier"
                    && let Some(decl) = local_binding(text, n, raw(text, fun), blocks)
                    && let Some(init) = decl.child_by_field_name("value")
                    && init.kind() == "closure_expression"
                {
                    return self.closure_result(text, init, blocks, depth);
                }
                if field(text, fun, "field") == Some("then")
                    && let Some(test) = fun.child_by_field_name("value")?.named_child(0)
                    && test.kind() == "binary_expression"
                    && matches!(
                        field(text, test, "operator"),
                        Some("==" | "!=" | "<" | ">" | "<=" | ">=" | "&&" | "||")
                    )
                    && let Some(c) = n.child_by_field_name("arguments")?.named_child(0)
                    && c.kind() == "closure_expression"
                    && let Some(value) = self.closure_result(text, c, blocks, depth)
                {
                    return self.facts.push(Expr::Project(value, "then".into()));
                }
                if field(text, fun, "name") == Some("new")
                    && let Some(path) = fun.child_by_field_name("path")
                    && matches!(path.kind(), "generic_type_with_turbofish" | "generic_type")
                    && matches!(
                        field(text, path, "type"),
                        Some("HashMap" | "BTreeMap" | "Vec")
                    )
                {
                    return self.facts.push(Expr::Known(ty(text, path, 0)));
                }
                let args = children(n.child_by_field_name("arguments")?)
                    .into_iter()
                    .take(8)
                    .map(|v| {
                        if v.kind() == "scoped_identifier" && raw(text, id) == "then" {
                            let (line, col) = coordinates(text, v.child_by_field_name("name")?);
                            self.facts.push(Expr::CallbackOutput(line, col))
                        } else if v.kind() == "closure_expression"
                            && matches!(raw(text, id), "and_then" | "find_map" | "map" | "then")
                        {
                            self.closure_result(text, v, blocks, depth)
                        } else if v.kind() == "closure_expression"
                            && fun.kind() != "field_expression"
                        {
                            let key = self.closure_result(text, v, blocks, depth)?;
                            self.facts.push(Expr::Project(key, "closure_result".into()))
                        } else {
                            self.expression(text, v, blocks, depth)
                        }
                    })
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

    fn closure_result<'t>(
        &mut self,
        text: &str,
        n: Node<'t>,
        blocks: &mut BlockBindings<'t>,
        depth: u8,
    ) -> Option<Key> {
        if let Some(t) = n.child_by_field_name("return_type") {
            return self.facts.push(Expr::Known(ty(text, t, 0)));
        }
        let mut body = n.child_by_field_name("body")?;
        if body.kind() == "block" {
            body = *children(body).last()?;
        }
        if body.kind() == "struct_expression"
            && let Some(path) = body.child_by_field_name("name")
            && path.kind() == "scoped_type_identifier"
            && let Some(owner) = field(text, path, "path")
            && owner.starts_with(char::is_uppercase)
        {
            return self.facts.push(Expr::Known(Ty::named(owner)));
        }
        self.expression(text, body, blocks, depth)
    }
    fn pattern(&mut self, text: &str, pat: Node, name: &str, key: Key, depth: u8) -> Option<Key> {
        if depth >= 12 {
            return None;
        }
        if raw(text, pat) == name {
            return Some(key);
        }
        match pat.kind() {
            "reference_pattern" | "mut_pattern" => {
                self.pattern(text, *children(pat).last()?, name, key, depth + 1)
            }
            "tuple_struct_pattern"
                if field(text, pat, "type") == Some("Err") && pat.named_child_count() == 2 =>
            {
                let k = self.facts.push(Expr::Project(key, "error".into()))?;
                self.pattern(text, pat.named_child(1)?, name, k, depth + 1)
            }
            "tuple_struct_pattern"
                if matches!(field(text, pat, "type"), Some("Some" | "Ok"))
                    && pat.named_child_count() == 2 =>
            {
                let k = self.facts.push(Expr::Propagate(key))?;
                self.pattern(text, pat.named_child(1)?, name, k, depth + 1)
            }
            "tuple_struct_pattern" => {
                let (base, case) = field(text, pat, "type")?.rsplit_once("::")?;
                let mut cursor = pat.walk();
                let parts: Vec<_> = pat
                    .children(&mut cursor)
                    .filter(|p| !p.is_extra() && (p.is_named() || p.kind() == "_"))
                    .skip(1)
                    .collect();
                if parts.iter().any(|p| p.kind() == "remaining_field_pattern") {
                    return None;
                }
                let i = parts.iter().position(|p| parameter_binds(text, *p, name))?;
                let k =
                    self.facts
                        .push(Expr::Variant(key, base.into(), case.into(), i.to_string()))?;
                self.pattern(text, parts[i], name, k, depth + 1)
            }
            "tuple_pattern" => {
                let mut cursor = pat.walk();
                let parts: Vec<_> = pat
                    .children(&mut cursor)
                    .filter(|p| !p.is_extra() && (p.is_named() || p.kind() == "_"))
                    .collect();
                if parts.iter().any(|p| p.kind() == "remaining_field_pattern") {
                    return None;
                }
                let pos = parts.iter().position(|p| parameter_binds(text, *p, name))?;
                let k = self.facts.push(Expr::Element(key, pos, parts.len()))?;
                self.pattern(text, parts[pos], name, k, depth + 1)
            }
            _ => None,
        }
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
                        if decl.child_by_field_name("type").is_none()
                            && raw(text, pat) == name
                            && let Some(keys) =
                                self.inserts.get(&decl.id()).and_then(Option::as_ref)
                        {
                            let constructor =
                                field(text, decl.child_by_field_name("value")?, "function")?;
                            let container = constructor.strip_suffix("::new")?;
                            let values = self
                                .facts
                                .push(Expr::Sequence(container.into(), keys.clone()))?;
                            return if container == "Vec" {
                                Some(values)
                            } else {
                                self.facts.push(Expr::Project(values, "map_values".into()))
                            };
                        }
                        let key = if let Some(t) = decl
                            .child_by_field_name("type")
                            .filter(|t| !raw(text, *t).contains("<_>"))
                        {
                            self.facts.push(Expr::Known(ty(text, t, 0)))?
                        } else if let Some(value) = decl.child_by_field_name("value") {
                            self.expression(text, value, blocks, depth)?
                        } else {
                            // A delayed initializer must be an unconditional assignment
                            // preceding the use in the same block.
                            let block = ancestors(n).find(|s| s.kind() == "block")?;
                            let assigned = children(block)
                                .into_iter()
                                .filter(|s| {
                                    s.start_byte() > decl.end_byte()
                                        && s.end_byte() <= n.start_byte()
                                        && s.kind() == "expression_statement"
                                })
                                .filter_map(|s| s.named_child(0))
                                .filter(|s| {
                                    s.kind() == "assignment_expression"
                                        && field(text, *s, "left") == Some(name)
                                });
                            let value = single(assigned)?.child_by_field_name("right")?;
                            self.expression(text, value, blocks, depth)?
                        };
                        return self.pattern(text, pat, name, key, 0);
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
                    let pattern = scope.child_by_field_name("pattern")?;
                    if scope.kind() == "for_expression" {
                        let k = self.expression(
                            text,
                            scope.child_by_field_name("value")?,
                            blocks,
                            depth,
                        )?;
                        let k = self.facts.push(Expr::Project(k, "for".into()))?;
                        return self.pattern(text, pattern, name, k, 0);
                    }
                    // match_pattern also contains its guard, whose uses are not bindings.
                    let pat = pattern.named_child(0)?;
                    if !parameter_binds(text, pat, name) {
                        continue;
                    }
                    if pat.kind() != "struct_pattern" {
                        let k = self.expression(
                            text,
                            scope.parent()?.parent()?.child_by_field_name("value")?,
                            blocks,
                            depth,
                        )?;
                        return self.pattern(text, pat, name, k, 0);
                    }
                    let member = children(pat).into_iter().find(|p| {
                        p.kind() == "field_pattern"
                            && field(text, *p, "pattern").unwrap_or(raw(text, *p)) == name
                    })?;
                    let key = field(text, member, "name").unwrap_or(name);
                    let k = self.expression(
                        text,
                        scope.parent()?.parent()?.child_by_field_name("value")?,
                        blocks,
                        depth,
                    )?;
                    let (base, case) = field(text, pat, "type")?.rsplit_once("::")?;
                    return self
                        .facts
                        .push(Expr::Variant(k, base.into(), case.into(), key.into()));
                }
                "closure_expression"
                    if scope
                        .child_by_field_name("parameters")
                        .is_some_and(|p| parameter_binds(text, p, name)) =>
                {
                    let params = scope.child_by_field_name("parameters")?;
                    if let Some(param) = children(params)
                        .into_iter()
                        .find(|p| field(text, *p, "pattern") == Some(name))
                    {
                        return self.facts.push(Expr::Known(ty(
                            text,
                            param.child_by_field_name("type")?,
                            0,
                        )));
                    }
                    let args = scope.parent()?;
                    if args.kind() != "arguments" {
                        return None;
                    }
                    let fun = args.parent()?.child_by_field_name("function")?;
                    let mut cursor = params.walk();
                    let inputs: Vec<_> = params
                        .children(&mut cursor)
                        .filter(|p| !p.is_extra() && (p.is_named() || p.kind() == "_"))
                        .collect();
                    if inputs.len() == 1
                        && args.named_child(0)? == scope
                        && let Some(op) = field(text, fun, "field")
                        && matches!(
                            op,
                            "map"
                                | "sort_by_key"
                                | "any"
                                | "all"
                                | "find_map"
                                | "filter"
                                | "find"
                                | "filter_map"
                                | "is_some_and"
                                | "is_none_or"
                                | "and_then"
                                | "is_ok_and"
                        )
                    {
                        let k = self.expression(
                            text,
                            fun.child_by_field_name("value")?,
                            blocks,
                            depth,
                        )?;
                        let k = self.facts.push(Expr::Project(k, op.into()))?;
                        return self.pattern(text, inputs[0], name, k, 0);
                    }
                    let parameter = inputs.iter().position(|p| raw(text, *p) == name)?;
                    let argument = children(args).into_iter().position(|a| a == scope)?;
                    let call = self.expression(text, args.parent()?, blocks, depth)?;
                    return self.facts.push(Expr::Callback {
                        call,
                        argument,
                        parameter,
                    });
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
                        let key = self.expression(
                            text,
                            clause.child_by_field_name("value")?,
                            blocks,
                            depth,
                        )?;
                        return self.pattern(text, pat, name, key, 0);
                    }
                }
                _ => {}
            }
        }
        None
    }
}
