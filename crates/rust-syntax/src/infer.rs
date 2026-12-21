//! Lower only expressions needed by a method receiver. Cache each initializer
//! once per syntax tree, sharing it across uses and destructured bindings.
use super::*;
use codegraph_api::inference::{Expected, Expr, Facts, Key, Signature, Ty};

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
pub struct Builder {
    pub facts: Facts,
    inserts: HashMap<usize, Option<Vec<Key>>>,
    cache: HashMap<usize, Option<Key>>,
    scanning_uses: bool,
    constraints: HashMap<usize, Key>,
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
    // A direct use in the same block can constrain an earlier initializer.
    // Stop at reassignment or shadowing. Do not descend into other scopes.
    fn later_argument<'t>(
        &mut self,
        text: &str,
        decl: Node<'t>,
        blocks: &mut BlockBindings<'t>,
    ) -> Option<Expected> {
        let binding = decl.child_by_field_name("pattern")?;
        if binding.kind() != "identifier"
            || children(decl)
                .iter()
                .any(|p| p.kind() == "mutable_specifier")
        {
            return None;
        }
        let name = raw(text, binding);
        let mut result = None;
        for stmt in
            std::iter::successors(decl.next_named_sibling(), |p| p.next_named_sibling()).take(64)
        {
            if stmt.kind() == "let_declaration"
                && stmt
                    .child_by_field_name("pattern")
                    .is_some_and(|p| parameter_binds(text, p, name))
            {
                break;
            }
            let Some(call) = (match stmt.kind() {
                "expression_statement" => stmt.named_child(0),
                "let_declaration" => stmt.child_by_field_name("value"),
                _ => Some(stmt),
            }) else {
                continue;
            };
            if matches!(
                call.kind(),
                "assignment_expression" | "compound_assignment_expr"
            ) && field(text, call, "left") == Some(name)
            {
                break;
            }
            if call.kind() != "call_expression" {
                continue;
            }
            for (pos, arg) in children(call.child_by_field_name("arguments")?)
                .into_iter()
                .enumerate()
            {
                if raw(text, arg) == name {
                    if result.is_some() {
                        return None;
                    }
                    result = Some(Expected::Argument(
                        self.expression(text, call, blocks, 0)?,
                        pos,
                    ));
                }
            }
        }
        result
    }
    pub fn qualified_argument<'t>(
        &mut self,
        text: &str,
        n: Node<'t>,
        site: (usize, usize),
        blocks: &mut BlockBindings<'t>,
    ) -> Option<()> {
        let args = n.child_by_field_name("arguments")?;
        let arg = args
            .named_children(&mut args.walk())
            .find(|child| !child.is_extra())?;
        let key = self.expression(text, arg, blocks, 0)?;
        self.facts
            .first_arguments
            .entry(site.0)
            .or_default()
            .push((site.1, key));
        Some(())
    }
    pub fn conversion<'t>(
        &mut self,
        text: &str,
        n: Node<'t>,
        site: (usize, usize),
        receiver: &Receiver,
        blocks: &mut BlockBindings<'t>,
    ) -> Option<()> {
        let fun = n.child_by_field_name("function")?;
        let (input, dest) = match receiver {
            _ if fun.kind() == "generic_function"
                && field(text, fun.child_by_field_name("function")?, "field") == Some("parse") =>
            {
                let dest = fun.child_by_field_name("type_arguments")?.named_child(0)?;
                (
                    fun.child_by_field_name("function")?
                        .child_by_field_name("value")?,
                    Expected::Explicit(ty(text, dest, 0)),
                )
            }
            Receiver::This if matches!(field(text, fun, "name"), Some("from" | "try_from")) => (
                n.child_by_field_name("arguments")?.named_child(0)?,
                Expected::Explicit(Ty::named("Self")),
            ),
            Receiver::Named(owner)
                if matches!(field(text, fun, "name"), Some("from" | "try_from")) =>
            {
                (
                    n.child_by_field_name("arguments")?.named_child(0)?,
                    Expected::Explicit(Ty::named(owner)),
                )
            }
            _ if matches!(field(text, fun, "field"), Some("into" | "try_into")) => {
                let mut value = n;
                let mut wrappers = Vec::new();
                if field(text, fun, "field") == Some("try_into") {
                    if value.parent()?.kind() == "try_expression" {
                        value = value.parent()?;
                    } else if let Some(field_node) =
                        value.parent().filter(|p| p.kind() == "field_expression")
                        && matches!(field(text, field_node, "field"), Some("unwrap" | "expect"))
                        && let Some(outer) = field_node
                            .parent()
                            .filter(|p| p.kind() == "call_expression")
                    {
                        value = outer;
                    } else {
                        wrappers.push("Result");
                    }
                }
                if let Some(closure) = value.parent().filter(|p| p.kind() == "closure_expression")
                    && let Some(outer) = closure.parent().and_then(|p| p.parent())
                    && field(text, outer.child_by_field_name("function")?, "field") == Some("map")
                {
                    wrappers.push("map");
                    value = outer;
                }
                while wrappers.len() < 8 {
                    let args = value.parent()?;
                    if args.kind() != "arguments" || args.named_child_count() != 1 {
                        break;
                    }
                    let wrapper = args.parent()?;
                    let name = match field(text, wrapper, "function")? {
                        "Ok" => "Result",
                        "Err" => "error",
                        "Some" => "Option",
                        "Box::new" => "Box",
                        "Arc::new" => "Arc",
                        "Rc::new" => "Rc",
                        _ => break,
                    };
                    wrappers.push(name);
                    value = wrapper;
                }
                for _ in 0..8 {
                    let parent = value.parent()?;
                    value = match parent.kind() {
                        "match_arm" if parent.child_by_field_name("value") == Some(value) => {
                            parent.parent()?.parent()?
                        }
                        "expression_statement" if !raw(text, parent).trim_end().ends_with(';') => {
                            parent
                        }
                        "parenthesized_expression" | "else_clause" | "reference_expression" => {
                            parent
                        }
                        "block"
                            if value.next_sibling().is_none_or(|s| s.kind() == "}")
                                && parent.parent()?.kind() == "if_expression" =>
                        {
                            parent.parent()?
                        }
                        "block"
                            if value.next_sibling().is_none_or(|s| s.kind() == "}")
                                && matches!(
                                    parent.parent()?.kind(),
                                    "match_arm" | "else_clause"
                                ) =>
                        {
                            parent
                        }
                        "if_expression"
                            if parent.child_by_field_name("alternative") == Some(value) =>
                        {
                            parent
                        }
                        _ => break,
                    };
                }
                let parent = value.parent()?;
                let mut dest = match parent.kind() {
                    "field_initializer" => {
                        let owner = parent.parent()?.parent()?.child_by_field_name("name")?;
                        Expected::Field(ty(text, owner, 0), field(text, parent, "field")?.into())
                    }
                    "return_expression" => {
                        let function = ancestors(parent)
                            .find(|a| matches!(a.kind(), "closure_expression" | "function_item"))?;
                        Expected::Explicit(ty(
                            text,
                            function.child_by_field_name("return_type")?,
                            0,
                        ))
                    }
                    "arguments" => {
                        let pos = children(parent).iter().position(|a| *a == value)?;
                        let key = self.expression(text, parent.parent()?, blocks, 0)?;
                        Expected::Argument(key, pos)
                    }
                    "let_declaration" => {
                        if let Some(t) = parent.child_by_field_name("type") {
                            Expected::Explicit(ty(text, t, 0))
                        } else {
                            self.later_argument(text, parent, blocks)?
                        }
                    }
                    "block"
                        if value.next_named_sibling().is_none()
                            && parent.parent()?.kind() == "function_item" =>
                    {
                        Expected::Explicit(ty(
                            text,
                            parent.parent()?.child_by_field_name("return_type")?,
                            0,
                        ))
                    }
                    _ => return None,
                };
                if !wrappers.is_empty() {
                    let path = wrappers
                        .into_iter()
                        .rev()
                        .map(|op| match op {
                            "error" => ("Result".to_owned(), 1),
                            "map" => ("Option|Result".to_owned(), 0),
                            _ => (op.to_owned(), 0),
                        })
                        .collect();
                    dest = Expected::Nested(Box::new(dest), path);
                }
                (fun.child_by_field_name("value")?, dest)
            }
            _ => return None,
        };
        let key = self.expression(text, input, blocks, 0)?;
        self.facts
            .conversions
            .entry(site.0)
            .or_default()
            .push((site.1, key, dest));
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
            if matches!(obj.kind(), "token_tree" | "?") {
                return self.macro_value(text, obj, blocks, 0);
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
            if base == obj
                && let Some(key) = self.macro_binding(text, base, blocks)
            {
                return key;
            }
            if super::macros::rebound(text, base) {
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
        let key = self.expression(text, value, blocks, 0)?;
        if let Some(arg) = n
            .child_by_field_name("arguments")
            .filter(|a| a.named_child_count() == 1)
            .and_then(|a| a.named_child(0))
            && arg.kind() == "identifier"
            && let Some(fun) = n
                .child_by_field_name("function")
                .and_then(|f| f.child_by_field_name("field"))
            && let Some(index) = self.expression(text, arg, blocks, 0)
        {
            let (line, col) = coordinates(text, fun);
            self.facts
                .first_arguments
                .entry(line)
                .or_default()
                .push((col, index));
        }
        Some(key)
    }
    // Return Some(None) for a binding that hides an outer value but has
    // no proven result type. Only lower complete, single-expression bindings.
    fn macro_binding<'t>(
        &mut self,
        text: &str,
        base: Node<'t>,
        blocks: &mut BlockBindings<'t>,
    ) -> Option<Option<Key>> {
        let name = raw(text, base);
        for scope in ancestors(base).take_while(|n| n.kind() == "token_tree") {
            let first = scope.child(0)?;
            if first.kind() == "("
                && let Some(bar) = first.next_sibling().filter(|v| v.kind() == "|")
                && let Some(param) = bar.next_sibling().filter(|v| raw(text, *v) == name)
                && param.next_sibling().is_some_and(|v| v.kind() == "|")
            {
                return Some((|| {
                    let op = scope.prev_sibling()?;
                    let projection = raw(text, op);
                    if !matches!(
                        projection,
                        "is_some_and" | "is_none_or" | "is_ok_and" | "map" | "and_then"
                    ) {
                        return None;
                    }
                    let receiver = op
                        .prev_sibling()
                        .filter(|v| v.kind() == ".")?
                        .prev_sibling()?;
                    let key = match receiver.kind() {
                        "token_tree" => self.macro_chain(text, receiver, blocks, 0)?,
                        "identifier" => self.expression(text, receiver, blocks, 0)?,
                        _ => return None,
                    };
                    self.facts.push(Expr::Project(key, projection.into()))
                })());
            }
            if first.kind() != "{" {
                continue;
            }
            let mut cursor = scope.walk();
            let decl = scope
                .children(&mut cursor)
                .take(4096)
                .take_while(|t| t.end_byte() <= base.start_byte())
                .filter(|t| {
                    t.kind() == "identifier"
                        && raw(text, *t) == name
                        && t.prev_sibling().is_some_and(|p| raw(text, p) == "let")
                })
                .last();
            if let Some(decl) = decl {
                return Some((|| {
                    let mut fun = decl
                        .next_sibling()
                        .filter(|s| s.kind() == "=")?
                        .next_sibling()?;
                    for _ in 0..12 {
                        if !fun.next_sibling().is_some_and(|s| s.kind() == "::") {
                            break;
                        }
                        fun = fun.next_sibling()?.next_sibling()?;
                    }
                    let args = fun.next_sibling().filter(|n| n.kind() == "token_tree")?;
                    if !args
                        .next_sibling()
                        .is_some_and(|n| n.kind() == ";" && n.end_byte() <= base.start_byte())
                    {
                        return None;
                    }
                    self.macro_chain(text, args, blocks, 0)
                })());
            }
        }
        None
    }
    fn macro_value<'t>(
        &mut self,
        text: &str,
        token: Node<'t>,
        blocks: &mut BlockBindings<'t>,
        depth: u8,
    ) -> Option<Key> {
        if depth >= 16 {
            return None;
        }
        match token.kind() {
            "?" => {
                let inner = self.macro_value(text, token.prev_sibling()?, blocks, depth + 1)?;
                self.facts.push(Expr::Propagate(inner))
            }
            "token_tree" => self.macro_chain(text, token, blocks, depth + 1),
            "identifier" | "self" if !token.prev_sibling().is_some_and(|s| s.kind() == "::") => {
                if let Some(dot) = token.prev_sibling().filter(|s| s.kind() == ".") {
                    let inner = self.macro_value(text, dot.prev_sibling()?, blocks, depth + 1)?;
                    self.facts.push(Expr::Field(inner, raw(text, token).into()))
                } else if super::macros::rebound(text, token) {
                    None
                } else {
                    self.expression(text, token, blocks, 0)
                }
            }
            _ => None,
        }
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
            Some(self.macro_value(text, prev, blocks, depth + 1)?)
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
            "integer_literal" => {
                let token = raw(text, n);
                let suffix = [
                    "usize", "isize", "u128", "i128", "u64", "i64", "u32", "i32", "u16", "i16",
                    "u8", "i8",
                ]
                .into_iter()
                .find(|s| token.ends_with(s))
                .unwrap_or("<integer>");
                Expr::Known(Ty::named(suffix))
            }
            "char_literal" => Expr::Known(Ty::named("char")),
            "string_literal" | "raw_string_literal" => Expr::Known(Ty::named("str")),
            "self" => {
                let key = self.facts.push(Expr::Known(Ty::named("Self")))?;
                let borrowed = ancestors(n)
                    .find(|a| a.kind() == "function_item")
                    .and_then(|a| a.child_by_field_name("parameters"))
                    .and_then(|p| p.named_child(0))
                    .is_some_and(|p| raw(text, p).starts_with('&'));
                if !borrowed {
                    return Some(key);
                }
                Expr::Borrow(key, 1)
            }
            "scoped_identifier" => {
                let path = field(text, n, "path")?;
                let case = field(text, n, "name")?;
                if !case.starts_with(char::is_uppercase) {
                    return None;
                }
                Expr::Associated(path.to_owned(), case.to_owned())
            }
            "struct_expression" => Expr::Known(ty(text, n.child_by_field_name("name")?, 0)),
            "reference_expression" => Expr::Borrow(expr(n.child_by_field_name("value")?)?, 1),
            "unary_expression" if raw(text, n).starts_with('*') => {
                Expr::Project(expr(n.named_child(0)?)?, "explicit_deref".into())
            }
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
                        if matches!(v.kind(), "scoped_identifier" | "identifier")
                            && matches!(
                                raw(text, id),
                                "then"
                                    | "map"
                                    | "and_then"
                                    | "filter_map"
                                    | "find_map"
                                    | "flat_map"
                                    | "map_err"
                            )
                            && (v.kind() != "identifier"
                                || local_binding(text, n, raw(text, v), blocks).is_none())
                        {
                            let (line, col) =
                                coordinates(text, v.child_by_field_name("name").unwrap_or(v));
                            self.facts.push(Expr::CallbackOutput(line, col))
                        } else if v.kind() == "closure_expression"
                            && matches!(
                                raw(text, id),
                                "and_then"
                                    | "map_err"
                                    | "find_map"
                                    | "filter_map"
                                    | "map"
                                    | "flat_map"
                                    | "then"
                            )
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
            "struct_pattern" => {
                let member = children(pat).into_iter().find(|item| {
                    item.kind() == "field_pattern"
                        && item.child_by_field_name("pattern").map_or_else(
                            || field(text, *item, "name") == Some(name),
                            |p| parameter_binds(text, p, name),
                        )
                })?;
                let field_name = field(text, member, "name")?;
                let field_key = self.facts.push(Expr::PatternField(
                    key,
                    field_name.into(),
                    field(text, pat, "type")?.into(),
                ))?;
                if let Some(sub) = member.child_by_field_name("pattern") {
                    self.pattern(text, sub, name, field_key, depth + 1)
                } else {
                    Some(field_key)
                }
            }
            "reference_pattern" | "mut_pattern" => {
                let key = if pat.kind() == "reference_pattern" {
                    self.facts
                        .push(Expr::Project(key, "pattern_deref".into()))?
                } else {
                    key
                };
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
            "slice_pattern" => {
                let part = children(pat)
                    .into_iter()
                    .find(|p| parameter_binds(text, *p, name))?;
                let k = self
                    .facts
                    .push(Expr::Project(key, "slice_pattern".into()))?;
                self.pattern(text, part, name, k, depth + 1)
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
                            let key = self.facts.push(Expr::Known(ty(text, t, 0)))?;
                            let item_refs = types::element_refs(text, t);
                            if item_refs > 0 {
                                self.facts.element_refs.insert(key, item_refs);
                            }
                            let refs = types::references(t);
                            if refs > 0 {
                                self.facts.push(Expr::Borrow(key, refs))?
                            } else {
                                key
                            }
                        } else if let Some(value) = decl.child_by_field_name("value") {
                            let key = self.expression(text, value, blocks, depth)?;
                            if self.scanning_uses
                                || value.kind() != "call_expression"
                                || pat.kind() != "identifier"
                            {
                                key
                            } else if let Some(&cached) = self.constraints.get(&decl.id()) {
                                cached
                            } else {
                                self.scanning_uses = true;
                                let later = self.later_argument(text, decl, blocks);
                                self.scanning_uses = false;
                                let result = if let Some(Expected::Argument(call, pos)) = later {
                                    self.facts.push(Expr::Constrained(key, call, pos))?
                                } else {
                                    key
                                };
                                self.constraints.insert(decl.id(), result);
                                result
                            }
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
                    let Some(param) = children(params).into_iter().find(|p| {
                        p.child_by_field_name("pattern")
                            .is_some_and(|pat| parameter_binds(text, pat, name))
                    }) else {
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
                    if let Some(bound) = types::constraint(text, scope, &value.0) {
                        value = types::bound_type(text, bound);
                    }
                    let mut key = self.facts.push(Expr::Known(value))?;
                    let item_refs = types::element_refs(text, t);
                    if item_refs > 0 {
                        self.facts.element_refs.insert(key, item_refs);
                    }
                    let refs = types::references(t);
                    if refs > 0 {
                        key = self.facts.push(Expr::Borrow(key, refs))?;
                    }
                    return self.pattern(text, param.child_by_field_name("pattern")?, name, key, 0);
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
                    // A guard binding can shadow both an arm binding and an outer local.
                    if let Some(condition) = pattern.child_by_field_name("condition") {
                        let clauses = if condition.kind() == "let_chain" {
                            children(condition)
                        } else {
                            vec![condition]
                        };
                        for clause in clauses.into_iter().rev().filter(|c| {
                            c.kind() == "let_condition" && c.end_byte() <= n.start_byte()
                        }) {
                            let pat = clause.child_by_field_name("pattern")?;
                            if parameter_binds(text, pat, name) {
                                let k = self.expression(
                                    text,
                                    clause.child_by_field_name("value")?,
                                    blocks,
                                    depth,
                                )?;
                                return self.pattern(text, pat, name, k, 0);
                            }
                        }
                    }
                    // match_pattern also contains its guard, whose uses are not bindings.
                    let pat = pattern.named_child(0)?;
                    if !parameter_binds(text, pat, name) {
                        continue;
                    }
                    if pat.kind() != "struct_pattern" {
                        let k = self
                            .expression(
                                text,
                                scope.parent()?.parent()?.child_by_field_name("value")?,
                                blocks,
                                depth,
                            )
                            .or_else(|| {
                                let (base, _) = field(text, pat, "type")?.rsplit_once("::")?;
                                self.facts.push(Expr::Known(Ty::named(base)))
                            })?;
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
                    if let Some(pat) = children(params)
                        .into_iter()
                        .find(|p| p.kind() == "struct_pattern" && parameter_binds(text, *p, name))
                    {
                        let key = self
                            .facts
                            .push(Expr::Known(Ty::named(field(text, pat, "type")?)))?;
                        return self.pattern(text, pat, name, key, 0);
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
                    if inputs.len() == 2
                        && let Some(
                            op
                            @ ("sort_by" | "sort_unstable_by" | "min_by" | "max_by" | "dedup_by"),
                        ) = field(text, fun, "field")
                        && args.named_child(0) == Some(scope)
                    {
                        let input = inputs
                            .into_iter()
                            .find(|v| parameter_binds(text, *v, name))?;
                        let key = self.expression(
                            text,
                            fun.child_by_field_name("value")?,
                            blocks,
                            depth,
                        )?;
                        let k = self.facts.push(Expr::Project(key, op.into()))?;
                        return self.pattern(text, input, name, k, 0);
                    }
                    if inputs.len() == 1
                        && let Some(op) = field(text, fun, "field")
                        && args.named_child(u32::from(matches!(op, "map_or" | "map_or_else")))?
                            == scope
                        && matches!(
                            op,
                            "map"
                                | "map_or"
                                | "map_or_default"
                                | "map_or_else"
                                | "partition_point"
                                | "position"
                                | "rposition"
                                | "for_each"
                                | "flat_map"
                                | "find_map"
                                | "max_by_key"
                                | "min_by_key"
                                | "sort_by_cached_key"
                                | "sort_unstable_by_key"
                                | "peeking_next"
                                | "sort_by_key"
                                | "any"
                                | "all"
                                | "inspect"
                                | "take_while"
                                | "skip_while"
                                | "filter"
                                | "find"
                                | "filter_map"
                                | "is_some_and"
                                | "is_none_or"
                                | "and_then"
                                | "is_ok_and"
                                | "map_err"
                                | "is_err_and"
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
