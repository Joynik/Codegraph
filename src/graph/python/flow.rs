//! Translate Python types and value bindings to shared expression facts.
use crate::graph::{inference::*, *};
use crate::syntax::{ancestors, field, raw};
use tree_sitter::Node;

pub(in crate::graph) struct PythonRules<'a> {
    pub graph: &'a Graph,
    pub paths: &'a HashMap<PathBuf, usize>,
    pub names: &'a HashMap<String, Vec<Id>>,
}
impl PythonRules<'_> {
    fn class(&self, mut file: usize, name: &str) -> Option<(usize, String)> {
        let mut key = name;
        for _ in 0..16 {
            let m = &self.graph.files[file];
            if m.incomplete {
                return None;
            }
            if m.python_bases.contains_key(key) {
                return Some((file, key.into()));
            }
            let (prefix, rest) = key.split_once('.').unwrap_or((key, ""));
            let (src, item) = m.imports.get(prefix)?;
            if src.is_empty() || item.is_empty() {
                return None;
            }
            if rest.is_empty() {
                key = item;
                file = self.graph.python_file(&m.path, src, self.paths)?;
            } else {
                let module = if item == "*" {
                    src.clone()
                } else {
                    format!("{src}/{item}")
                };
                file = self.graph.python_file(&m.path, &module, self.paths)?;
                key = rest;
            }
        }
        None
    }
    pub fn lookup(&self, file: usize, owner: &str, name: &str, skip: usize) -> Option<Id> {
        let candidates = self.names.get(name)?;
        let origin = self.class(file, owner)?;
        let order = linearize(origin, |(i, class)| {
            if *i == usize::MAX {
                return Some(Vec::new());
            }
            let parents = self.graph.files[*i].python_bases.get(class)?;
            Some(
                parents
                    .iter()
                    .map(|p| self.class(*i, p).unwrap_or_else(|| (usize::MAX, p.clone())))
                    .collect(),
            )
        })?;
        for (i, class) in order.into_iter().skip(skip) {
            if i == usize::MAX {
                return None;
            }
            let mut hits = candidates.iter().copied().filter(|&id| {
                id.0 == i
                    && self.graph.function(id).owner == class
                    && self.graph.function(id).parent.is_none()
            });
            if let Some(hit) = hits.next() {
                return hits.next().is_none().then_some(hit);
            }
        }
        None
    }
}
impl Rules for PythonRules<'_> {
    fn imported(&self, file: usize, source: &str, name: &str) -> Option<Ty> {
        let file = self
            .graph
            .python_file(&self.graph.files[file].path, source, self.paths)?;
        Some(Ty::named(name).with_origin(file))
    }
    fn declaration(&self, ty: &Ty) -> Option<(usize, String)> {
        self.class(ty.2, &ty.0)
    }
    fn method(&self, ty: &Ty, name: &str) -> Option<Id> {
        self.lookup(ty.2, &ty.0, name, 0)
    }
    fn deref<'a>(&self, ty: &'a Ty) -> &'a Ty {
        ty
    }
    fn project(&self, ty: &Ty, op: &str) -> Option<Ty> {
        let kind = ty.0.rsplit('.').next()?;
        let index = match (kind, op) {
            ("dict" | "Dict" | "Mapping", "value" | "index") => 1,
            ("dict" | "Dict" | "Mapping", "item") => 0,
            (
                "list" | "List" | "Sequence" | "Iterable" | "Iterator" | "set" | "Set" | "tuple"
                | "Tuple",
                "item" | "index",
            ) => 0,
            _ => return None,
        };
        ty.1.get(index).cloned()
    }
    fn propagate(&self, _: &Ty) -> Option<Ty> {
        None
    }
    fn compatible(&self, a: &Ty, b: &Ty) -> bool {
        a == b
    }
    fn uses_argument(&self, _: &str) -> bool {
        false
    }
    fn intrinsic(&self, _: usize, _: &Call, _: Option<&Ty>, _: Option<Ty>, _: &[Ty]) -> Option<Ty> {
        None
    }
}

fn annotation(value: &str, depth: u8) -> Option<Ty> {
    if depth > 12 {
        return None;
    }
    let s = value
        .trim()
        .trim_matches(['\'', '"'])
        .trim_end_matches("| None")
        .trim();
    if !s.is_empty() && s.chars().all(|c| c.is_alphanumeric() || "._".contains(c)) {
        return Some(Ty::named(s));
    }
    if let Some((name, args)) = s.strip_suffix(']')?.split_once('[') {
        let mut start = 0;
        let mut level = 0usize;
        let mut types = vec![];
        for (i, c) in args.char_indices().chain([(args.len(), ',')]) {
            match c {
                '[' => level += 1,
                ']' => level = level.checked_sub(1)?,
                ',' if level == 0 => {
                    let part = args[start..i].trim();
                    if part != "..." {
                        types.push(annotation(part, depth + 1)?)
                    }
                    start = i + 1;
                }
                _ => {}
            }
        }
        if name.rsplit('.').next() == Some("Optional") {
            return types.pop();
        }
        return Some(Ty(
            if name == "tuple" || name == "Tuple" {
                "()"
            } else {
                name
            }
            .into(),
            types,
            0,
        ));
    }
    None
}

#[derive(Default)]
pub(in crate::graph) struct Builder<'a> {
    pub facts: Facts,
    pub imports: extract::LocalImports,
    values: HashMap<(usize, String), Option<Node<'a>>>,
    types: HashMap<(usize, String), Ty>,
    unpacked: HashMap<(usize, String), (Node<'a>, usize, usize)>,
    cache: HashMap<usize, Key>,
}
fn scope(n: Node) -> Option<Node> {
    ancestors(n).find(|a| a.kind() == "function_definition")
}
fn owner<'a>(text: &'a str, n: Node) -> Option<&'a str> {
    field(
        text,
        ancestors(n).find(|a| a.kind() == "class_definition")?,
        "name",
    )
}
impl<'a> Builder<'a> {
    pub fn observe(&mut self, text: &str, n: Node<'a>, index: usize) {
        if n.kind() == "function_definition" {
            let output = if let Some(hint) = field(text, n, "return_type") {
                annotation(hint, 0)
            } else {
                // A single direct constructor return has no competing branch.
                n.child_by_field_name("body")
                    .filter(|body| body.named_child_count() == 1)
                    .and_then(|body| body.named_child(0))
                    .filter(|stmt| stmt.kind() == "return_statement")
                    .and_then(|stmt| stmt.named_child(0))
                    .filter(|value| value.kind() == "call")
                    .and_then(|value| field(text, value, "function"))
                    .filter(|name| name.starts_with(char::is_uppercase))
                    .filter(|name| {
                        !field(text, n, "parameters")
                            .unwrap_or("")
                            .split(|c: char| !c.is_alphanumeric() && c != '_')
                            .any(|p| p == *name)
                    })
                    .map(Ty::named)
            };
            if let Some(output) = output {
                self.facts.returns.insert(
                    index,
                    Signature {
                        output,
                        ..Default::default()
                    },
                );
            }
            if let Some(params) = n.child_by_field_name("parameters") {
                let mut c = params.walk();
                for param in params.named_children(&mut c) {
                    let id = param
                        .child_by_field_name("name")
                        .or_else(|| param.named_child(0))
                        .unwrap_or(param);
                    let key = (n.id(), raw(text, id).to_owned());
                    self.values.insert(key.clone(), None);
                    if let Some(ty) = field(text, param, "type").and_then(|s| annotation(s, 0)) {
                        self.types.insert(key, ty);
                    }
                }
            }
            return;
        }
        if !matches!(
            n.kind(),
            "assignment"
                | "augmented_assignment"
                | "for_statement"
                | "for_in_clause"
                | "named_expression"
        ) {
            return;
        }
        let Some(fun) = scope(n) else { return };
        let Some(left) = n
            .child_by_field_name("left")
            .or_else(|| n.child_by_field_name("name"))
        else {
            return;
        };
        let ty = field(text, n, "type").and_then(|s| annotation(s, 0));
        let name = raw(text, left);
        let key = (fun.id(), name.to_owned());
        let direct = n.parent().and_then(|p| p.parent()) == fun.child_by_field_name("body");
        if let Some(attr) = name.strip_prefix("self.")
            && field(text, fun, "name") == Some("__init__")
            && let Some(class) = owner(text, fun)
        {
            let value = ty.or_else(|| {
                direct
                    .then(|| self.simple(text, n.child_by_field_name("right")?, fun))
                    .flatten()
            });
            let fields = &mut self.facts.fields.entry(class.into()).or_default().1;
            if let Some(ty) = value {
                fields
                    .entry(attr.into())
                    .and_modify(|old| {
                        if *old != ty {
                            *old = Ty::default()
                        }
                    })
                    .or_insert(ty);
            } else {
                fields.insert(attr.into(), Ty::default());
            }
            return;
        }
        if n.kind() == "for_in_clause" {
            return;
        }
        if matches!(left.kind(), "pattern_list" | "tuple_pattern") {
            let mut c = left.walk();
            for (i, id) in left.named_children(&mut c).enumerate() {
                let binding = (fun.id(), raw(text, id).to_owned());
                self.values.insert(binding.clone(), None);
                self.types.remove(&binding);
                self.unpacked.remove(&binding);
                if direct && let Some(rhs) = n.child_by_field_name("right") {
                    self.unpacked
                        .insert(binding, (rhs, i, left.named_child_count()));
                }
            }
            return;
        }
        if left.kind() != "identifier" {
            return;
        }
        self.unpacked.remove(&key);
        if let Some(ty) = ty {
            self.types.insert(key.clone(), ty);
        } else {
            self.types.remove(&key);
        }
        let guarded = n
            .parent()
            .and_then(|p| p.parent())
            .and_then(|p| p.parent())
            .is_some_and(|p| p.kind() == "try_statement")
            && self
                .values
                .get(&key)
                .is_some_and(|v| v.is_some_and(|v| v.kind() == "none"));
        let value = if n.kind() == "for_statement" {
            Some(n)
        } else if n.kind() == "assignment" && (direct || guarded) {
            n.child_by_field_name("right")
        } else {
            None
        };
        self.values.insert(key, value);
    }
    fn simple(&self, text: &str, n: Node, fun: Node) -> Option<Ty> {
        match n.kind() {
            "call" => {
                let name = field(text, n, "function")?;
                if self
                    .values
                    .contains_key(&(fun.id(), name.split('.').next()?.into()))
                {
                    return None;
                }
                Some(Ty::named(name))
            }
            "identifier" => self.types.get(&(fun.id(), raw(text, n).into())).cloned(),
            _ => None,
        }
    }
    pub fn receiver(&mut self, text: &str, n: Node<'a>) -> Option<Key> {
        let obj = n
            .child_by_field_name("function")?
            .child_by_field_name("object")?;
        self.expr(text, obj, 0)
    }
    fn expr(&mut self, text: &str, n: Node<'a>, depth: u8) -> Option<Key> {
        if depth >= 24 {
            return None;
        }
        if let Some(key) = self.cache.get(&n.id()) {
            return Some(*key);
        }

        let fun = scope(n)?;
        let next = depth + 1;
        let expr = match n.kind() {
            "identifier" => {
                let name = raw(text, n);
                if name == "self" || name == "cls" {
                    let binding = ancestors(n)
                        .filter(|v| v.kind() == "function_definition")
                        .find(|f| self.values.contains_key(&(f.id(), name.into())))?;
                    let params = binding.child_by_field_name("parameters")?;
                    if raw(text, params.named_child(0)?).split(':').next()?.trim() != name
                        || self.values.get(&(binding.id(), name.into()))?.is_some()
                    {
                        return None;
                    }
                    Expr::Known(Ty::named(owner(text, binding)?))
                } else {
                    for parent in ancestors(n).take_while(|p| *p != fun).filter(|p| {
                        p.kind().ends_with("comprehension") || p.kind() == "generator_expression"
                    }) {
                        let mut c = parent.walk();
                        for clause in parent
                            .named_children(&mut c)
                            .filter(|v| v.kind() == "for_in_clause")
                        {
                            if let Some(id) = clause.child_by_field_name("left")
                                && (raw(text, id) == name
                                    || id.kind() == "pattern_list"
                                        && raw(text, id.named_child(1)?) == name)
                            {
                                let right = clause.child_by_field_name("right")?;
                                return self.item(text, right, next, id.kind() == "pattern_list");
                            }
                        }
                    }
                    let key = (fun.id(), name.into());
                    if let Some(&(rhs, i, len)) = self.unpacked.get(&key) {
                        if rhs.end_byte() > n.start_byte() {
                            return None;
                        }
                        Expr::Element(self.expr(text, rhs, next)?, i, len)
                    } else if let Some(ty) = self.types.get(&key) {
                        Expr::Known(ty.clone())
                    } else {
                        let value = (*self.values.get(&key)?)?;
                        if value.kind() == "for_statement" {
                            if !ancestors(n).any(|p| Some(p) == value.child_by_field_name("body")) {
                                return None;
                            }
                            return self.item(
                                text,
                                value.child_by_field_name("right")?,
                                next,
                                false,
                            );
                        }
                        if value.end_byte() > n.start_byte() {
                            return None;
                        }
                        if ancestors(value)
                            .nth(3)
                            .is_some_and(|p| p.kind() == "try_statement")
                            && !ancestors(n).any(|p| {
                                p.kind() == "block"
                                    && p.parent().is_some_and(|branch| {
                                        branch.child_by_field_name("consequence") == Some(p)
                                            && field(text, branch, "condition").is_some_and(
                                                |cond| {
                                                    cond.strip_suffix(" is not None") == Some(name)
                                                },
                                            )
                                    })
                            })
                        {
                            return None;
                        }
                        return self.expr(text, value, next);
                    }
                }
            }
            "attribute" => Expr::Field(
                self.expr(text, n.child_by_field_name("object")?, next)?,
                field(text, n, "attribute")?.into(),
            ),
            "call" => {
                let callee = n.child_by_field_name("function")?;
                let id = callee.child_by_field_name("attribute").unwrap_or(callee);
                let name = raw(text, id);
                if callee.kind() == "identifier"
                    && name.starts_with(char::is_uppercase)
                    && let Some(Receiver::Imported(source, symbol)) = self.imports.lookup(n, name)
                    && !self.values.contains_key(&(fun.id(), name.to_owned()))
                {
                    Expr::Imported(source, symbol)
                } else if name.starts_with(char::is_uppercase) {
                    Expr::Known(self.simple(text, n, fun)?)
                } else {
                    let object = callee
                        .child_by_field_name("object")
                        .and_then(|o| self.expr(text, o, next));
                    Expr::Invoke {
                        site: extract::coordinates(text, id),
                        object,
                        args: vec![],
                        types: vec![],
                    }
                }
            }
            "list" | "tuple" if n.named_child_count() <= 16 => {
                let mut c = n.walk();
                Expr::Sequence(
                    "list".into(),
                    n.named_children(&mut c)
                        .map(|x| self.expr(text, x, next))
                        .collect::<Option<_>>()?,
                )
            }
            "subscript" => Expr::Project(
                self.expr(text, n.child_by_field_name("value")?, next)?,
                "index".into(),
            ),
            "await" | "parenthesized_expression" => {
                return self.expr(text, n.named_child(0)?, next);
            }
            _ => return None,
        };
        let key = self.facts.push(expr)?;
        self.cache.insert(n.id(), key);
        Some(key)
    }
    fn item(&mut self, text: &str, n: Node<'a>, depth: u8, pair: bool) -> Option<Key> {
        let (object, op) = if let Some(f) = n.child_by_field_name("function")
            && field(text, f, "attribute") == Some(if pair { "items" } else { "values" })
        {
            (f.child_by_field_name("object")?, "value")
        } else if pair {
            return None;
        } else {
            (n, "item")
        };
        let key = self.expr(text, object, depth)?;
        self.facts.push(Expr::Project(key, op.into()))
    }
}
