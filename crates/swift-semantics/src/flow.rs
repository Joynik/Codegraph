//! Lower Swift expressions to the shared bounded inference engine.
use super::*;
use inference::{Expr, Key, Ty};

fn ty(s: &str) -> Option<Ty> {
    fn parse(s: &str, d: u8) -> Option<Ty> {
        let d = d.checked_sub(1)?;
        let s = s.trim().trim_end_matches(['?', '!']);
        let s = s
            .strip_prefix("some ")
            .or_else(|| s.strip_prefix("any "))
            .unwrap_or(s);
        if let Some(items) = s.strip_prefix('(').and_then(|s| s.strip_suffix(')')) {
            return Some(Ty(
                "()".into(),
                items
                    .split(',')
                    .map(|v| parse(v, d))
                    .collect::<Option<_>>()?,
                0,
            ));
        }
        if let Some(item) = s.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            return Some(Ty("Array".into(), vec![parse(item, d)?], 0));
        }
        if let Some((name, args)) = s.strip_suffix('>').and_then(|s| s.split_once('<')) {
            let mut level = 0i32;
            let args = args
                .split(|c| {
                    match c {
                        '<' => level += 1,
                        '>' => level -= 1,
                        _ => {}
                    }
                    c == ',' && level == 0
                })
                .map(|s| parse(s, d))
                .collect::<Option<_>>()?;
            return Some(Ty(name.into(), args, 0));
        }
        (!s.is_empty()
            && s.chars()
                .all(|c| c.is_alphanumeric() || c == '_' || c == '.'))
        .then(|| Ty::named(s))
    }
    parse(s, 16)
}
fn annotation(text: &str, n: Node) -> Option<Ty> {
    let v = children(n).find(|v| {
        v.kind() == "type_annotation" || v.prev_sibling().is_some_and(|p| p.kind() == "->")
    })?;
    ty(raw(text, v).trim_start_matches(':'))
}
#[derive(Default)]
pub(super) struct Builder {
    pub facts: inference::Facts,
    values: HashMap<usize, HashMap<String, Option<Key>>>,
    nested: HashMap<usize, HashMap<String, String>>,
    view_params: HashMap<usize, Vec<String>>,
    cache: HashMap<usize, Option<Key>>,
}
impl Builder {
    fn bind(&mut self, n: Node, name: &str, k: Option<Key>) {
        self.values
            .entry(n.id())
            .or_default()
            .insert(name.into(), k);
    }
    fn known(&mut self, t: Ty) -> Option<Key> {
        self.facts.push(Expr::Known(t))
    }
    fn qualify(&self, n: Node, t: &mut Ty) {
        t.qualify(&|s| ancestors(n).find_map(|v| self.nested.get(&v.id())?.get(s).cloned()))
    }
    fn binding_type(&mut self, n: Node, mut t: Ty) -> Option<Key> {
        self.qualify(n, &mut t);
        if ancestors(n).any(|a| {
            self.view_params
                .get(&a.id())
                .is_some_and(|v| v.contains(&t.0))
        }) {
            self.known(Ty::named("View"))
        } else {
            self.known(t)
        }
    }
    pub fn observe(&mut self, text: &str, n: Node, data: &mut Data, i: usize) {
        let Some(p) = n.parent() else { return };
        match n.kind() {
            "class_declaration" | "protocol_declaration" => {
                let Some(name) = field(text, n, "name") else {
                    return;
                };
                if let Some(params) = children(n).find(|v| v.kind() == "type_parameters") {
                    for param in children(params) {
                        if let Some((var, base)) = raw(text, param).split_once(':')
                            && base.trim() == "View"
                        {
                            self.view_params
                                .entry(n.id())
                                .or_default()
                                .push(var.trim().into());
                        }
                    }
                }
                let outer = owner(text, n);
                let full = if outer.is_empty() {
                    name.to_owned()
                } else {
                    format!("{outer}.{name}")
                };
                let name = full.as_str();
                // Register members before walking the body, including forward declarations.
                if let Some(body) =
                    children(n).find(|v| matches!(v.kind(), "class_body" | "enum_class_body"))
                {
                    for child in children(body).filter(|v| v.kind() == "class_declaration") {
                        if let Some(inner) = field(text, child, "name") {
                            self.nested
                                .entry(n.id())
                                .or_default()
                                .insert(inner.into(), format!("{name}.{inner}"));
                        }
                    }
                }
                let bases = data.parents.entry(name.into()).or_default();
                bases.extend(
                    children(n)
                        .filter(|v| v.kind() == "inheritance_specifier")
                        .filter_map(|v| field(text, v, "inherits_from").map(String::from)),
                );
                if bases.iter().any(|v| v == "ViewModifier") {
                    self.view_params
                        .entry(n.id())
                        .or_default()
                        .push("Content".into());
                }
                if let Some(base) = data.parents[name].first() {
                    self.facts.field_bases.insert(name.into(), Ty::named(base));
                }
                if field(text, n, "declaration_kind") != Some("extension") {
                    let fields = self.facts.fields.entry(name.into()).or_default();
                    if let Some(params) = children(n).find(|c| c.kind() == "type_parameters") {
                        fields.0 = children(params)
                            .filter_map(|v| v.named_child(0))
                            .map(|v| raw(text, v).into())
                            .collect();
                    }
                }
            }
            "function_declaration" => {
                if let Some(mut output) = annotation(text, n) {
                    self.qualify(n, &mut output);
                    let name = owner(text, n);
                    let mut sig = inference::Signature {
                        output,
                        ..Default::default()
                    };
                    if let Some((vars, _)) =
                        self.facts.fields.get(&name).filter(|f| !f.0.is_empty())
                    {
                        sig.owner_generics = vars.clone();
                        sig.owner = Some(Ty(name, vars.iter().map(|s| Ty::named(s)).collect(), 0));
                    }
                    self.facts.returns.insert(i, sig);
                }
            }
            "parameter" => {
                if let Some(name) = field(text, n, "name") {
                    let k = raw(text, n)
                        .split_once(':')
                        .and_then(|v| ty(v.1))
                        .and_then(|mut t| {
                            if t.0 == "Configuration"
                                && data.imports.iter().any(|s| s == "SwiftUI")
                                && data.parents.get(&owner(text, n)).is_some_and(|v| {
                                    v.iter().any(|b| {
                                        matches!(
                                            b.as_str(),
                                            "ButtonStyle" | "PrimitiveButtonStyle" | "ToggleStyle"
                                        )
                                    })
                                })
                            {
                                t.0 = "SwiftUI.StyleConfiguration".into();
                                self.facts
                                    .fields
                                    .entry(t.0.clone())
                                    .or_default()
                                    .1
                                    .insert("label".into(), Ty::named("View"));
                                data.parents.entry(t.0.clone()).or_default();
                            }
                            self.binding_type(n, t)
                        });
                    self.bind(p, name, k);
                }
            }
            "property_declaration" => {
                let Some(id) = property(n) else {
                    if let Some(pattern) = n.child_by_field_name("name")
                        && let Some(v) = n.child_by_field_name("value")
                        && let Some(key) = self.expr(text, v, 20)
                    {
                        let items = children(pattern)
                            .filter(|v| v.kind() == "pattern")
                            .collect::<Vec<_>>();
                        for (i, item) in items.iter().enumerate() {
                            let k = self.facts.push(Expr::Element(key, i, items.len()));
                            self.bind(p, raw(text, *item), k)
                        }
                    }
                    return;
                };
                let name = raw(text, id);
                let value = n.child_by_field_name("value");
                let mut t = annotation(text, n)
                    .or_else(|| {
                        let s = raw(text, n)
                            .strip_prefix("@Environment(")?
                            .split_once(".self)")?
                            .0;
                        ty(s)
                    })
                    .or_else(|| constructor(text, value?).map(|s| Ty::named(&s)));
                if let Some(t) = &mut t {
                    self.qualify(n, t)
                }
                if p.kind() == "class_body"
                    && let Some(t) = &t
                {
                    self.facts
                        .fields
                        .entry(owner(text, n))
                        .or_default()
                        .1
                        .insert(name.into(), t.clone());
                }
                let k = t
                    .and_then(|t| self.binding_type(n, t))
                    .or_else(|| self.expr(text, value?, 20));
                self.bind(p, name, k);
            }
            "for_statement" => {
                if let (Some(item), Some(seq)) =
                    (field(text, n, "item"), n.child_by_field_name("collection"))
                {
                    let k = self
                        .expr(text, seq, 20)
                        .and_then(|v| self.facts.push(Expr::Project(v, "item".into())));
                    self.bind(n, item, k)
                }
            }
            "if_statement" | "guard_statement" => {
                if let Some(id) = n.child_by_field_name("bound_identifier") {
                    let v = id
                        .next_named_sibling()
                        .filter(|_| id.next_sibling().is_some_and(|v| v.kind() == "="))
                        .unwrap_or(id);
                    let k = self.expr(text, v, 20);
                    self.bind(
                        if n.kind() == "guard_statement" { p } else { n },
                        raw(text, id),
                        k,
                    )
                }
            }
            "lambda_literal" => {
                let Some(call) = p.parent().filter(|c| c.kind() == "call_expression") else {
                    return;
                };
                let Some(nav) = call.named_child(0) else {
                    return;
                };
                if matches!(
                    field(text, nav, "suffix"),
                    Some(
                        ".map"
                            | ".filter"
                            | ".forEach"
                            | ".compactMap"
                            | ".first"
                            | ".contains"
                            | ".flatMap"
                            | ".allSatisfy"
                    )
                ) && let Some(seq) = nav.child_by_field_name("target")
                {
                    let k = self
                        .expr(text, seq, 20)
                        .and_then(|v| self.facts.push(Expr::Project(v, "item".into())));
                    let params = n.child_by_field_name("type").and_then(|v| {
                        children(v).find(|p| p.kind() == "lambda_function_type_parameters")
                    });
                    let names: Vec<_> = params
                        .into_iter()
                        .flat_map(children)
                        .filter_map(|v| field(text, v, "name"))
                        .collect();
                    match names.as_slice() {
                        [] => self.bind(n, "$0", k),
                        [name] => self.bind(n, name, k),
                        many => {
                            for (i, name) in many.iter().enumerate() {
                                let value = k.and_then(|key| {
                                    self.facts.push(Expr::Element(key, i, many.len()))
                                });
                                self.bind(n, name, value)
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }
    fn expr(&mut self, text: &str, n: Node, d: u8) -> Option<Key> {
        let d = d.checked_sub(1)?;
        if let Some(k) = self.cache.get(&n.id()) {
            return *k;
        }
        let k = self.lower(text, n, d);
        self.cache.insert(n.id(), k);
        k
    }
    fn lower(&mut self, text: &str, n: Node, d: u8) -> Option<Key> {
        let s = raw(text, n);
        let e = match n.kind() {
            "simple_identifier" | "self_expression" => {
                for a in ancestors(n) {
                    if let Some(k) = self.values.get(&a.id()).and_then(|v| v.get(s)) {
                        return *k;
                    }
                }
                if s == "self" || s == "Self" {
                    return self.known(Ty::named(&owner(text, n)));
                }
                if s.starts_with(char::is_uppercase) {
                    return self.known(Ty::named(s));
                }
                let k = self.known(Ty::named(&owner(text, n)))?;
                Expr::Field(k, s.into())
            }
            "array_literal" if n.named_child_count() <= 32 => Expr::Sequence(
                "Array".into(),
                children(n)
                    .map(|v| self.expr(text, v, d))
                    .collect::<Option<_>>()?,
            ),
            "nil_coalescing_expression" => return self.expr(text, children(n).last()?, d),
            "directly_assignable_expression"
            | "try_expression"
            | "await_expression"
            | "postfix_expression"
            | "tuple_expression" => {
                return self.expr(
                    text,
                    n.child_by_field_name("expr")
                        .or_else(|| children(n).last())?,
                    d,
                );
            }
            "ternary_expression" => Expr::Join(
                self.expr(text, n.child_by_field_name("if_true")?, d)?,
                self.expr(text, n.child_by_field_name("if_false")?, d)?,
            ),
            "navigation_expression" => {
                let k = self.expr(text, n.child_by_field_name("target")?, d)?;
                let name = field(text, n.child_by_field_name("suffix")?, "suffix")?;
                if matches!(name, "first" | "last") {
                    Expr::Project(k, "item".into())
                } else {
                    if s.starts_with("Color.") {
                        return self.known(Ty::named("Color"));
                    }
                    Expr::Field(k, name.into())
                }
            }
            "call_expression" => {
                if let Some(t) = constructor(text, n) {
                    return self.known(Ty::named(&t));
                }
                let fun = n.named_child(0)?;
                if matches!(field(text, fun, "suffix"), Some(".map" | ".compactMap"))
                    && let Some(body) = children(n)
                        .find(|v| v.kind() == "call_suffix")
                        .and_then(|s| children(s).find(|v| v.kind() == "lambda_literal"))
                        .and_then(|l| children(l).find(|v| v.kind() == "statements"))
                    && body.named_child_count() == 1
                    && let Some(k) = self.expr(text, body.named_child(0)?, d)
                {
                    return self.facts.push(Expr::Sequence("Array".into(), vec![k]));
                }
                let obj = fun
                    .child_by_field_name("target")
                    .and_then(|v| self.expr(text, v, d));
                let id = fun
                    .child_by_field_name("suffix")
                    .and_then(|v| v.child_by_field_name("suffix"))
                    .unwrap_or(fun);
                Expr::Invoke {
                    site: coordinates(text, id),
                    object: obj,
                    args: vec![],
                    types: vec![],
                }
            }
            _ => return None,
        };
        self.facts.push(e)
    }
    pub fn receiver(&mut self, text: &str, n: Node, r: Receiver, owner: &str) -> Receiver {
        let Some(fun) = n.named_child(0) else {
            return r;
        };
        if fun.kind() == "prefix_expression" && raw(text, fun).starts_with('.') {
            for a in ancestors(n) {
                match a.kind() {
                    "property_declaration" | "function_declaration" => {
                        return annotation(text, a)
                            .map_or(Receiver::Unknown, |t| Receiver::Named(t.0));
                    }
                    "assignment" => {
                        return a
                            .child_by_field_name("target")
                            .and_then(|v| self.expr(text, v, 20))
                            .map_or(Receiver::Unknown, |k| {
                                Receiver::Inferred(k, Frontend::named("Swift"))
                            });
                    }
                    "value_argument" | "call_expression" => break,
                    _ => {}
                }
            }
            return Receiver::Unknown;
        }
        if let Some(v) = fun.child_by_field_name("target") {
            if raw(text, v) == "super" {
                return self
                    .facts
                    .field_bases
                    .get(owner)
                    .map_or(Receiver::Unknown, |t| Receiver::Named(t.0.clone()));
            }
            if r == Receiver::Unknown || matches!(&r,Receiver::Named(s) if s.contains('<')) {
                return self
                    .expr(text, v, 20)
                    .map_or(r, |k| Receiver::Inferred(k, Frontend::named("Swift")));
            }
        }
        r
    }
}

pub(super) fn inherits(g: &Graph, file: usize, name: &str, base: &str) -> bool {
    if name.is_empty() {
        return false;
    }
    let mut todo = vec![name];
    let mut seen = Vec::new();
    while let Some(t) = todo.pop() {
        if seen.len() >= 32 {
            return false;
        }
        if seen.contains(&t) {
            continue;
        }
        seen.push(t);
        if base == "View"
            && view(t)
            && g.files[file]
                .language
                .swift
                .as_ref()
                .is_some_and(|d| d.imports.iter().any(|s| s == "SwiftUI"))
        {
            return true;
        }
        for &i in g.targets.types.get(t).into_iter().flatten() {
            if visible(g, file, i) {
                for b in &g.files[i].language.swift.as_ref().unwrap().parents[t] {
                    if b == base {
                        return true;
                    }
                    todo.push(b)
                }
            }
        }
    }
    false
}
fn view(t: &str) -> bool {
    matches!(
        t,
        "Text"
            | "ViewThatFits"
            | "Table"
            | "TextEditor"
            | "Button"
            | "HStack"
            | "VStack"
            | "ZStack"
            | "Picker"
            | "List"
            | "ScrollView"
            | "Toggle"
            | "Image"
            | "Group"
            | "TextField"
            | "Color"
            | "Label"
            | "Form"
            | "Section"
            | "Spacer"
    )
}
pub struct SwiftRules<'a> {
    pub graph: &'a Graph,
    pub names: &'a HashMap<String, Vec<Id>>,
}
impl inference::Rules for SwiftRules<'_> {
    fn declaration(&self, t: &Ty) -> Option<(usize, String)> {
        let i = single(
            self.graph
                .targets
                .types
                .get(t.head())?
                .iter()
                .copied()
                .filter(|&i| {
                    visible(self.graph, t.2, i)
                        && self.graph.files[i]
                            .facts
                            .as_ref()
                            .is_some_and(|f| f.fields.contains_key(t.head()))
                }),
        )?;
        Some((i, t.0.clone()))
    }
    fn field_declaration(&self, t: &Ty, name: &str) -> Option<(usize, String)> {
        if t.0 == "SwiftUI.StyleConfiguration" {
            return Some((t.2, t.0.clone()));
        }
        let mut files = self
            .graph
            .targets
            .types
            .get(t.head())?
            .iter()
            .copied()
            .filter(|&i| {
                visible(self.graph, t.2, i)
                    && self.graph.files[i]
                        .facts
                        .as_ref()
                        .and_then(|f| f.fields.get(t.head()))
                        .is_some_and(|(_, fields)| fields.contains_key(name))
            });
        match files.next() {
            Some(i) => files.next().is_none().then(|| (i, t.0.clone())),
            None => self.declaration(t),
        }
    }
    fn method(&self, _: &Ty, _: &str) -> Option<Id> {
        None
    }
    fn site_method(&self, from: Id, t: &Ty, c: &Call) -> Option<Id> {
        super::method(self.graph, from, c, self.names.get(&c.name)?, t.head())
    }
    fn deref<'a>(&self, t: &'a Ty) -> &'a Ty {
        t
    }
    fn project(&self, t: &Ty, _: &str) -> Option<Ty> {
        matches!(t.head(), "Array" | "Set" | "Collection").then(|| t.1.first().cloned())?
    }
    fn propagate(&self, t: &Ty) -> Option<Ty> {
        Some(t.clone())
    }
    fn compatible(&self, a: &Ty, b: &Ty) -> bool {
        a.0 == b.0 && a.1 == b.1
    }
    fn uses_argument(&self, _: &str) -> bool {
        false
    }
    fn intrinsic(
        &self,
        file: usize,
        c: &Call,
        obj: Option<&Ty>,
        _: Option<Ty>,
        _: &[Ty],
    ) -> Option<Ty> {
        let t = obj?;
        match c.name.as_str() {
            "enumerated" => Some(Ty(
                "Array".into(),
                vec![Ty(
                    "()".into(),
                    vec![Ty::named("Int"), self.project(t, "item")?],
                    file,
                )],
                file,
            )),
            "filter" | "sorted" | "reversed" => Some(t.clone()),
            "first" | "last" => self.project(t, "item"),
            "tableStyle"
            | "multilineTextAlignment"
            | "focused"
            | "confirmationDialog"
            | "labeledContentStyle"
            | "tint"
            | "scrollContentBackground"
            | "textFieldStyle"
            | "listStyle"
            | "toggleStyle"
            | "pickerStyle"
            | "sheet"
            | "navigationTitle"
            | "toolbar"
            | "task"
            | "alert"
            | "onDisappear"
            | "padding"
            | "frame"
            | "font"
            | "background"
            | "foregroundStyle"
            | "overlay"
            | "disabled"
            | "buttonStyle"
            | "help"
            | "environment"
            | "modifier"
            | "onAppear"
            | "onChange"
            | "accessibilityIdentifier"
            | "clipShape"
            | "controlSize"
            | "labelsHidden"
                if t.head() == "View" || inherits(self.graph, file, t.head(), "View") =>
            {
                Some(Ty("View".into(), vec![], file))
            }
            _ => None,
        }
    }
}
