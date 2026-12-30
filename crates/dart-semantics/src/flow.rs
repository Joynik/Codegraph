//! Lower Dart expressions into the same bounded graph used for other frontends.
use super::*;
use inference::{Expr, Facts, Key, Signature, Ty};

fn ty(text: &str, n: Node) -> Option<Ty> {
    let label = raw(text, n).split(['<', '?', ' ']).next()?;
    if label.is_empty() || matches!(label, "void" | "dynamic" | "var") {
        return None;
    }
    let mut t = Ty::named(label);
    if let Some(args) = children(n).find(|c| c.kind() == "type_arguments") {
        for arg in children(args) {
            t.1.push(Ty::named(raw(text, arg).trim_end_matches('?')));
        }
    }
    Some(t)
}
pub(super) fn output(facts: &mut Facts, text: &str, sig: Node, index: usize, owner: &str) {
    let result = if sig.kind().ends_with("constructor_signature") {
        Some(Ty::named(owner))
    } else {
        sig.child_by_field_name("return_type")
            .and_then(|t| ty(text, t))
    };
    if let Some(output) = result {
        facts.returns.insert(
            index,
            Signature {
                output,
                ..Default::default()
            },
        );
    }
}
fn constructor(text: &str, n: Node) -> Option<Ty> {
    if let Some(t) = n.child_by_field_name("type") {
        return ty(text, t);
    }
    let f = n.child_by_field_name("function")?;
    let name = raw(text, f);
    if field(text, f, "object") == Some("ProviderScope")
        && field(text, f, "property") == Some("containerOf")
    {
        return Some(Ty::named("ProviderContainer"));
    }
    if f.kind() == "instantiation_expression" {
        let head = field(text, f, "function")?;
        if head.trim_start_matches('_').starts_with(char::is_uppercase) {
            return ty(text, f);
        }
    }
    (f.kind() == "identifier" && name.trim_start_matches('_').starts_with(char::is_uppercase))
        .then(|| Ty::named(name))
}
pub(super) fn field_type(facts: &mut Facts, text: &str, n: Node, owner: &str) {
    let Some(name) = field(text, n, "name") else {
        return;
    };
    let Some(decl) = n.parent().and_then(|p| p.parent()) else {
        return;
    };
    let t = children(decl).find(|v| v.kind() == "type");
    let result = t
        .and_then(|v| ty(text, v))
        .or_else(|| constructor(text, n.child_by_field_name("value")?));
    if let Some(t) = result {
        facts
            .fields
            .entry(owner.into())
            .or_default()
            .1
            .insert(name.into(), t);
    }
    if let Some(params) = t
        .and_then(|v| v.named_child(0))
        .filter(|v| v.kind() == "function_type")
        .and_then(|v| children(v).find(|p| p.kind() == "parameter_type_list"))
    {
        let types = children(params)
            .map(|p| {
                p.named_child(0)
                    .and_then(|v| v.child_by_field_name("type"))
                    .and_then(|v| ty(text, v))
                    .unwrap_or_default()
            })
            .collect();
        facts
            .named_callbacks
            .entry(owner.into())
            .or_default()
            .insert(name.into(), types);
    }
}
fn callback(text: &str, n: Node, facts: &Facts) -> Option<Ty> {
    let params = n.parent()?;
    let closure = params.parent()?;
    let arg = closure.parent()?;
    if closure.kind() != "function_expression" || arg.kind() != "named_argument" {
        return None;
    }
    let widget = arg.parent()?.parent()?.child_by_field_name("function")?;
    let key = raw(text, arg.named_child(0)?).trim_end_matches(':');
    let index = children(params).position(|c| c == n)?;
    facts
        .named_callbacks
        .get(raw(text, widget))?
        .get(key)?
        .get(index)
        .filter(|t| !t.0.is_empty())
        .cloned()
}

#[derive(Default)]
pub(super) struct Scope<'a> {
    owner: String,
    locals: inference::LexicalScope<'a>,
}
impl<'a> Scope<'a> {
    pub fn new(owner: &str) -> Self {
        Self {
            owner: owner.into(),
            ..Default::default()
        }
    }
    // A local function inherits the bindings visible at its declaration.
    // Later assignments in either scope must not update the other scope.
    pub fn capture(&self) -> Self {
        Self {
            owner: self.owner.clone(),
            locals: self.locals.capture(),
        }
    }
    pub fn bound(&self, name: &str) -> bool {
        self.locals.vars.contains_key(name)
    }
    fn provider_receiver(&self, obj: &str, facts: &Facts) -> bool {
        if let Some(Some(key)) = self.locals.vars.get(obj) {
            return matches!(facts.expressions.get(*key as usize),Some(Expr::Known(t)) if matches!(t.0.as_str(),"ProviderContainer"|"Ref"|"WidgetRef"));
        }
        matches!(obj, "ref" | "widget.ref")
    }
    fn expr(&self, text: &str, n: Node, facts: &mut Facts, depth: u8) -> Option<Key> {
        let d = depth.checked_sub(1)?;
        let expr = match n.kind() {
            "identifier" => {
                let name = raw(text, n);
                if let Some(key) = self.locals.vars.get(name) {
                    return *key;
                }
                if let Some(t) = facts
                    .fields
                    .get(&self.owner)
                    .and_then(|(_, fs)| fs.get(name))
                    .or_else(|| facts.fields.get("").and_then(|(_, fs)| fs.get(name)))
                {
                    Expr::Known(t.clone())
                } else if name.trim_start_matches('_').starts_with(char::is_uppercase) {
                    Expr::Known(Ty::named(name))
                } else {
                    return None;
                }
            }
            "conditional_expression" => Expr::Join(
                self.expr(text, n.child_by_field_name("consequence")?, facts, d)?,
                self.expr(text, n.child_by_field_name("alternative")?, facts, d)?,
            ),
            "parenthesized_expression" | "unary_expression" | "null_assertion_expression" => {
                return self.expr(text, n.named_child(0)?, facts, d);
            }
            "await_expression" => Expr::Propagate(self.expr(text, n.named_child(0)?, facts, d)?),
            "member_expression" | "null_aware_member_expression" => {
                let obj = n.child_by_field_name("object")?;
                let name = field(text, n, "property")?;
                if raw(text, obj) == "this" && !self.owner.is_empty() {
                    let key = facts.push(Expr::Known(Ty::named(&self.owner)))?;
                    return facts.push(Expr::Field(key, name.into()));
                }
                if name.trim_start_matches('_').starts_with(char::is_uppercase)
                    && obj.kind() == "identifier"
                {
                    Expr::Known(Ty::named(raw(text, n)))
                } else {
                    Expr::Field(self.expr(text, obj, facts, d)?, name.into())
                }
            }
            "call_expression" | "new_expression" | "const_object_expression" => {
                if let Some(t) = constructor(text, n) {
                    Expr::Known(t)
                } else {
                    let f = n.child_by_field_name("function")?;
                    let site = f.child_by_field_name("property").unwrap_or(f);
                    if matches!(raw(text, site), "read" | "watch")
                        && field(text, f, "object")
                            .is_some_and(|obj| self.provider_receiver(obj, facts))
                    {
                        let arg = n.child_by_field_name("arguments")?.named_child(0)?;
                        let key = if arg.kind() == "identifier" {
                            arg
                        } else if field(text, arg, "property") == Some("notifier") {
                            arg.child_by_field_name("object")?
                        } else {
                            return None;
                        };
                        Expr::Imported(
                            if key == arg { "value" } else { "notifier" }.into(),
                            raw(text, key).into(),
                        )
                    } else {
                        let object = f
                            .child_by_field_name("object")
                            .and_then(|o| self.expr(text, o, facts, d));
                        Expr::Invoke {
                            site: coordinates(text, site),
                            object,
                            args: vec![],
                            types: vec![],
                        }
                    }
                }
            }
            _ => return None,
        };
        facts.push(expr)
    }
    pub fn visit(&mut self, text: &'a str, n: Node, facts: &mut Facts) {
        self.locals.advance(n.start_byte());
        if n.kind() == "for_statement"
            && let Some(name) = field(text, n, "name")
            && let Some(value) = n.child_by_field_name("value")
            && field(text, value, "property") == Some("values")
            && let Some(owner) = field(text, value, "object")
        {
            let key = facts.push(Expr::Unit(owner.into()));
            self.locals.bind(value.end_byte(), name, key, n.end_byte());
            return;
        }
        if !matches!(
            n.kind(),
            "formal_parameter" | "initialized_variable_declaration" | "assignment_expression"
        ) {
            return;
        }
        let assign = n.kind() == "assignment_expression";
        let Some(name) = field(text, n, if assign { "left" } else { "name" }).or_else(|| {
            (n.kind() == "formal_parameter")
                .then(|| n.named_child(0))
                .flatten()
                .filter(|v| v.kind() == "identifier")
                .map(|v| raw(text, v))
        }) else {
            return;
        };
        if assign && !self.locals.vars.contains_key(name) {
            return;
        }
        let declared = children(n)
            .find(|v| v.kind() == "type")
            .and_then(|v| ty(text, v))
            .or_else(|| callback(text, n, facts));
        let key = if let Some(t) = declared {
            facts.push(Expr::Known(t))
        } else {
            n.child_by_field_name(if assign { "right" } else { "value" })
                .and_then(|v| self.expr(text, v, facts, 20))
        };
        let end = ancestors(n)
            .find(|a| {
                matches!(
                    a.kind(),
                    "block" | "function_expression" | "function_declaration" | "method_declaration"
                )
            })
            .map_or(usize::MAX, |a| a.end_byte());
        // A write in a conditional block cannot prove the value after the join.
        if assign
            && let Some(branch) = ancestors(n)
                .take_while(|a| {
                    !matches!(
                        a.kind(),
                        "function_expression" | "function_declaration" | "method_declaration"
                    )
                })
                .find(|a| {
                    matches!(
                        a.kind(),
                        "if_statement" | "switch_statement" | "while_statement" | "for_statement"
                    )
                })
        {
            self.locals
                .conditional(n.end_byte(), name, key, end.min(branch.end_byte()), facts);
        } else {
            self.locals.bind(n.end_byte(), name, key, end);
        }
    }
    pub fn receiver(&self, text: &str, n: Node, facts: &mut Facts, old: Receiver) -> Receiver {
        let Some(o) =
            codegraph_dart_syntax::callable(n).and_then(|v| v.child_by_field_name("object"))
        else {
            return old;
        };
        if matches!(old, Receiver::Super | Receiver::This) {
            return old;
        }
        if o.kind() == "identifier"
            && !self.locals.vars.contains_key(raw(text, o))
            && !facts
                .fields
                .get(&self.owner)
                .is_some_and(|(_, fs)| fs.contains_key(raw(text, o)))
            && !facts
                .fields
                .get("")
                .is_some_and(|(_, fs)| fs.contains_key(raw(text, o)))
        {
            return old;
        }
        self.expr(text, o, facts, 20)
            .map_or(Receiver::Unknown, |k| {
                Receiver::Inferred(k, Frontend::named("Dart"))
            })
    }
}

pub struct DartRules<'a> {
    pub graph: &'a Graph,
    pub paths: &'a HashMap<PathBuf, usize>,
    pub names: &'a HashMap<String, Vec<Id>>,
}
impl DartRules<'_> {
    fn candidates(&self, file: usize, prefix: &str, name: &str) -> Vec<usize> {
        let file = library_id(self.graph, file, self.paths);
        let m = &self.graph.files[file];
        let mut files = vec![];
        if prefix.is_empty() {
            files.push(file);
        }
        for import in &m.language.dart_imports {
            let Some(path) = &import.path else { continue };
            let (alias, spec) = (&import.alias, &import.spec);
            if prefix != alias || spec.starts_with("import_specification ") && !visible(spec, name)
            {
                continue;
            }
            if let Some(&i) = self.paths.get(path) {
                files.push(i);
                let lib = &self.graph.files[i];
                for part in &lib.language.dart_imports {
                    if let Some(path) = &part.path
                        && part.spec.starts_with("part_directive ")
                        && let Some(&j) = self.paths.get(path)
                        && library(self.graph, &self.graph.files[j], self.paths) == Some(&lib.path)
                    {
                        files.push(j);
                    }
                }
            }
        }
        files.sort_unstable();
        files.dedup();
        files
    }
}
impl inference::Rules for DartRules<'_> {
    fn imported(&self, file: usize, mode: &str, name: &str) -> Option<Ty> {
        let (file, ty) = single(self.candidates(file, "", name).into_iter().filter_map(|i| {
            Some((
                i,
                self.graph.files[i]
                    .facts
                    .as_ref()?
                    .fields
                    .get("")?
                    .1
                    .get(name)?,
            ))
        }))?;
        let arg = match (ty.0.as_str(), mode) {
            ("Provider" | "StateProvider", "value")
            | ("NotifierProvider" | "StateNotifierProvider", "notifier") => 0,
            ("NotifierProvider" | "StateNotifierProvider", "value") => 1,
            _ => return None,
        };
        Some(ty.1.get(arg)?.clone().with_origin(file))
    }
    fn declaration(&self, t: &Ty) -> Option<(usize, String)> {
        let (alias, name) = t.0.split_once('.').unwrap_or(("", &t.0));
        let declares = |i: usize| {
            self.graph.files[i]
                .facts
                .as_ref()
                .is_some_and(|f| f.fields.contains_key(name))
        };
        let file = if alias.is_empty() && declares(t.2) {
            t.2
        } else {
            single(
                self.candidates(t.2, alias, name)
                    .into_iter()
                    .filter(|i| declares(*i)),
            )?
        };
        Some((file, name.into()))
    }
    fn method(&self, t: &Ty, name: &str) -> Option<Id> {
        let ids = self.names.get(name)?;
        let (mut file, mut owner) = self.declaration(t)?;
        for _ in 0..12 {
            let mut found = ids
                .iter()
                .copied()
                .filter(|id| id.0 == file && self.graph.function(*id).owner == owner)
                .peekable();
            if found.peek().is_some() {
                return single(found);
            }
            let Some(base) = self.graph.files[file].bases.get(&owner) else {
                break;
            };
            let Some(next) = self.declaration(&Ty::named(base).with_origin(file)) else {
                break;
            };
            (file, owner) = next;
        }
        None
    }
    fn site_method(&self, from: Id, t: &Ty, c: &Call) -> Option<Id> {
        let ids = self.names.get(&c.name)?;
        if let Some(id) = self.method(t, &c.name) {
            if !callable_target(self.graph, id, c) {
                return None;
            }
            if c.name.starts_with('_')
                && id.0 != from.0
                && library_id(self.graph, id.0, self.paths)
                    != library_id(self.graph, from.0, self.paths)
            {
                return None;
            }
            return Some(id);
        }
        let origin = self.declaration(t)?;
        single(ids.iter().copied().filter(|id| {
            if !callable_target(self.graph, *id, c) {
                return false;
            }
            let owner = &self.graph.function(*id).owner;
            self.graph.files[id.0]
                .facts
                .as_ref()
                .and_then(|f| f.extensions.get(owner))
                .is_some_and(|base| {
                    self.declaration(&Ty::named(base).with_origin(id.0)) == Some(origin.clone())
                        && self.candidates(from.0, "", owner).contains(&id.0)
                })
        }))
    }
    fn deref<'a>(&self, t: &'a Ty) -> &'a Ty {
        t
    }
    fn project(&self, _: &Ty, _: &str) -> Option<Ty> {
        None
    }
    fn propagate(&self, t: &Ty) -> Option<Ty> {
        if matches!(t.0.as_str(), "Future" | "FutureOr") {
            t.1.first().cloned()
        } else {
            Some(t.clone())
        }
    }
    fn compatible(&self, a: &Ty, b: &Ty) -> bool {
        a == b
            || (a.1 == b.1
                && self
                    .declaration(a)
                    .is_some_and(|id| Some(id) == self.declaration(b)))
    }
    fn uses_argument(&self, _: &str) -> bool {
        false
    }
    fn intrinsic(&self, _: usize, _: &Call, _: Option<&Ty>, _: Option<Ty>, _: &[Ty]) -> Option<Ty> {
        None
    }
}
