//! Lower Dart expressions into the same bounded graph used for other frontends.
use super::*;
use inference::{Expr, Facts, Key, Signature, Ty};

pub(super) fn parameters(text: &str, n: Node) -> Vec<String> {
    children(n)
        .find(|p| p.kind() == "type_parameters")
        .into_iter()
        .flat_map(children)
        .filter_map(|p| field(text, p, "name").map(str::to_owned))
        .collect()
}

pub(super) fn primary_fields(facts: &mut Facts, text: &str, params: Node, owner: &str) {
    codegraph_syntax::walk_pruned(params, |n| {
        if n.kind() != "formal_parameter" {
            return true;
        }
        if let Some(name) = field(text, n, "name")
            && let Some(t) = children(n)
                .find(|v| v.kind() == "type")
                .and_then(|v| ty(text, v))
            && raw(text, n)
                .split_whitespace()
                .any(|w| matches!(w, "var" | "final"))
        {
            facts
                .fields
                .entry(owner.into())
                .or_default()
                .1
                .insert(name.into(), t);
        }
        false
    });
}

pub(super) fn ty(text: &str, n: Node) -> Option<Ty> {
    parse_ty(text, n, 12)
}
fn parse_ty(text: &str, n: Node, depth: u8) -> Option<Ty> {
    let depth = depth.checked_sub(1)?;
    if n.kind() == "comment"
        || n.named_child(0)
            .is_some_and(|v| v.kind() == "function_type")
    {
        return None;
    }
    let label = raw(text, n).split(['<', '?', ' ']).next()?;
    if label.is_empty() || matches!(label, "void" | "dynamic" | "var") {
        return None;
    }
    let mut t = Ty::named(label);
    if let Some(args) = children(n).find(|c| c.kind() == "type_arguments") {
        for arg in children(args) {
            if arg.kind() == "type" {
                t.1.push(parse_ty(text, arg, depth).unwrap_or_default());
            }
        }
    }
    Some(t)
}
/// Local typedefs retain their declared parameter types, including arguments
/// substituted by an inherited method's class or method type variables.
pub(super) type CallbackAliases = HashMap<String, (Vec<String>, Vec<Ty>)>;

fn callback_types(t: Node, text: &str) -> Option<Vec<Ty>> {
    let fun = t.named_child(0).filter(|n| n.kind() == "function_type")?;
    let list = children(fun).find(|n| n.kind() == "parameter_type_list")?;
    Some(
        children(list)
            .filter(|v| v.kind() == "normal_parameter_type")
            .map(|v| {
                v.named_child(0)
                    .and_then(|p| ty(text, p.child_by_field_name("type").unwrap_or(p)))
                    .unwrap_or_default()
            })
            .collect(),
    )
}

pub(super) fn aliases(tree: Node, text: &str) -> CallbackAliases {
    children(tree)
        .filter(|n| n.kind() == "type_alias")
        .filter_map(|n| {
            let id = n.named_child(0)?;
            let t = children(n).find(|c| c.kind() == "type")?;
            Some((
                raw(text, id).to_owned(),
                (parameters(text, n), callback_types(t, text)?),
            ))
        })
        .collect()
}

pub(super) fn closure_types(text: &str, t: Node, aliases: &CallbackAliases) -> Option<Vec<Ty>> {
    if let Some(args) = callback_types(t, text) {
        return Some(args);
    }
    if aliases.is_empty() {
        return None;
    }
    let t = ty(text, t)?;
    let (vars, params) = aliases.get(&t.0)?;
    if vars.len() != t.1.len() {
        return None;
    }
    let env = vars.iter().cloned().zip(t.1).collect();
    let mut room = 64;
    params
        .iter()
        .map(|arg| arg.instantiate(0, &env, &mut room))
        .collect()
}

pub(super) fn output(
    facts: &mut Facts,
    text: &str,
    sig: Node,
    index: usize,
    owner: &str,
    aliases: &CallbackAliases,
) {
    let result = if sig.kind().ends_with("constructor_signature") {
        Some(Ty::named(owner))
    } else {
        sig.child_by_field_name("return_type")
            .and_then(|t| ty(text, t))
    };
    let extension = ancestors(sig)
        .find(|n| is_type(*n))
        .and_then(|v| v.child_by_field_name("class"))
        .and_then(|t| ty(text, t));
    let mut callbacks = BTreeMap::new();
    for (i, param) in children(sig)
        .find(|v| v.kind() == "formal_parameter_list")
        .into_iter()
        .flat_map(children)
        .enumerate()
    {
        let Some(outer) = children(param).find(|v| v.kind() == "type") else {
            continue;
        };
        let inner = if outer.named_child(0).is_some_and(|v| raw(text, v) == "Map") {
            children(outer)
                .find(|v| v.kind() == "type_arguments")
                .and_then(|args| args.named_child(1))
                .unwrap_or(outer)
        } else {
            outer
        };
        if let Some(params) = closure_types(text, inner, aliases) {
            callbacks.insert(i, params);
        }
    }
    if let Some(params) = children(sig).find(|n| n.kind() == "formal_parameter_list") {
        callbacks::primary(facts, index, text, params, aliases);
    }
    if result.is_none()
        && callbacks.is_empty()
        && extension.is_none()
        && !facts.callback_labels.contains_key(&index)
    {
        return;
    }
    if !callbacks.is_empty() {
        facts.callbacks.insert(index, callbacks);
    }
    let output = result.unwrap_or_default();
    if sig.kind() == "getter_signature"
        && let Some(id) = children(sig).find(|c| c.kind() == "identifier")
    {
        facts
            .fields
            .entry(owner.into())
            .or_default()
            .1
            .insert(raw(text, id).into(), output.clone());
    }
    let generics = parameters(text, sig);
    let owner_generics = facts
        .fields
        .get(owner)
        .map(|v| v.0.clone())
        .unwrap_or_default();
    let pattern = if let Some(pattern) = extension {
        Some(pattern)
    } else if owner_generics.is_empty() {
        None
    } else {
        let mut pattern = Ty::named(owner);
        pattern.1 = owner_generics.iter().map(|n| Ty::named(n)).collect();
        Some(pattern)
    };
    let parameters = children(sig)
        .find(|v| v.kind() == "formal_parameter_list")
        .into_iter()
        .flat_map(children)
        .map(|p| {
            children(p)
                .find(|v| v.kind() == "type")
                .and_then(|v| {
                    if let Some(fun) = v.named_child(0).filter(|f| f.kind() == "function_type")
                        && children(fun).any(|n| {
                            n.kind() == "parameter_type_list" && n.named_child_count() == 0
                        })
                    {
                        let mut t = Ty::named("Function");
                        t.1.push(ty(text, fun.named_child(0)?)?);
                        return Some(t);
                    }
                    ty(text, v)
                })
                .unwrap_or_default()
        })
        .collect();
    facts.returns.insert(
        index,
        Signature {
            output,
            generics,
            owner: pattern,
            owner_generics,
            parameters,
            ..Default::default()
        },
    );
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
    if f.kind() == "member_expression"
        && f.child_by_field_name("object")?.kind() == "identifier"
        && field(text, f, "property")?
            .trim_start_matches(['_', '$'])
            .starts_with(char::is_uppercase)
    {
        return Some(Ty::named(name));
    }
    if f.kind() == "instantiation_expression" {
        let head = field(text, f, "function")?;
        if head
            .rsplit('.')
            .next()?
            .trim_start_matches(['_', '$'])
            .starts_with(char::is_uppercase)
        {
            return ty(text, f);
        }
    }
    (f.kind() == "identifier"
        && name
            .trim_start_matches(['_', '$'])
            .starts_with(char::is_uppercase))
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
        .or_else(|| constructor(text, n.child_by_field_name("value")?))
        .or_else(|| {
            // Infer a singleton only from a verified named constructor of
            // the enclosing class. A static function can return another type.
            let f = n
                .child_by_field_name("value")?
                .child_by_field_name("function")?;
            let class = ancestors(n).find(|v| is_type(*v))?;
            let primary = children(class).find(|v| v.kind() == "primary_constructor")?;
            let named = field(text, primary, "name")?;
            (field(text, f, "object") == Some(owner) && field(text, f, "property") == Some(named))
                .then(|| Ty::named(owner))
        });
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
    bounds: inference::Bindings,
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
            bounds: self.bounds.clone(),
            locals: self.locals.capture(),
        }
    }
    pub fn bind_bounds(&mut self, text: &str, decl: Node) {
        let class = ancestors(decl).find(|a| is_type(*a));
        let sig = children(decl)
            .find(|n| matches!(n.kind(), "method_signature" | "function_signature"))
            .and_then(|n| {
                if n.kind() == "method_signature" {
                    n.named_child(0)
                } else {
                    Some(n)
                }
            });
        for node in class.into_iter().chain(sig) {
            if let Some(params) = children(node).find(|p| p.kind() == "type_parameters") {
                for param in children(params) {
                    let Some(name) = field(text, param, "name") else {
                        continue;
                    };
                    self.bounds.remove(name);
                    if let Some(base) = param
                        .child_by_field_name("bound")
                        .and_then(|b| ty(text, b))
                        .and_then(|t| t.instantiate(0, &self.bounds, &mut 64))
                    {
                        self.bounds.insert(name.into(), base);
                    }
                }
            }
        }
    }
    pub fn initializer_parameters(&mut self, text: &'a str, params: Node, facts: &mut Facts) {
        codegraph_syntax::walk_pruned(params, |n| {
            if n.kind() != "formal_parameter" {
                return true;
            }
            if let Some(name) = field(text, n, "name") {
                let key = children(n)
                    .find(|c| c.kind() == "type")
                    .and_then(|v| ty(text, v))
                    .and_then(|t| self.known(t, facts));
                self.locals.vars.insert(name, key);
            }
            false
        });
    }
    fn known(&self, t: Ty, facts: &mut Facts) -> Option<Key> {
        let t = if self.bounds.is_empty() {
            t
        } else {
            t.instantiate(0, &self.bounds, &mut 64)?
        };
        facts.push(Expr::Known(t))
    }
    pub fn bound(&self, name: &str) -> bool {
        self.locals.vars.contains_key(name)
    }
    pub fn callable_receiver(&self, name: &str) -> Receiver {
        self.locals
            .vars
            .get(name)
            .copied()
            .flatten()
            .map_or(Receiver::Unknown, |k| {
                Receiver::Inferred(k, Frontend::named("Dart"))
            })
    }
    fn provider_receiver(&self, obj: &str, facts: &Facts) -> bool {
        if let Some(Some(key)) = self.locals.vars.get(obj) {
            return match facts.expressions.get(*key as usize) {
                Some(Expr::Known(t)) => {
                    matches!(t.0.as_str(), "ProviderContainer" | "Ref" | "WidgetRef")
                }
                // A deferred callback parameter still has no declared type here.
                Some(Expr::Callback { .. } | Expr::NamedCallback { .. }) => obj == "ref",
                _ => false,
            };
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
                    return self.known(t.clone(), facts);
                } else if name
                    .trim_start_matches(['_', '$'])
                    .starts_with(char::is_uppercase)
                {
                    Expr::Known(Ty::named(name))
                } else {
                    Expr::Associated(self.owner.clone(), name.into())
                }
            }
            "type_cast_expression" => Expr::Known(promotions::cast_type(text, n)?),
            "decimal_floating_point_literal" | "double_literal" => Expr::Known(Ty::named("double")),
            "decimal_integer_literal" | "hex_integer_literal" => Expr::Known(Ty::named("int")),
            "multiplicative_expression" | "additive_expression" => {
                let op = field(text, n, "operator")?;
                if !matches!(op, "+" | "-" | "*" | "/" | "%" | "~/") {
                    return None;
                }
                let left = self.expr(text, n.named_child(0)?, facts, d)?;
                let right = self.expr(text, children(n).last()?, facts, d);
                Expr::Binary(left, op.into(), right)
            }
            "constructor_tearoff" => {
                let name = raw(text, n).strip_suffix(".new")?;
                let mut t = Ty::named("Function");
                t.1.push(Ty::named(name));
                Expr::Known(t)
            }
            "function_expression"
                if n.child_by_field_name("parameters")?.named_child_count() == 0 =>
            {
                let body = n.child_by_field_name("body")?;
                if !raw(text, body).trim_start().starts_with("=>") {
                    return None;
                }
                let value = self.expr(text, body.named_child(0)?, facts, d)?;
                Expr::Project(value, "factory".into())
            }
            "if_null_expression" => Expr::Join(
                self.expr(text, n.named_child(0)?, facts, d)?,
                self.expr(text, n.named_child(1)?, facts, d)?,
            ),
            "index_expression" => Expr::Project(
                self.expr(text, n.child_by_field_name("object")?, facts, d)?,
                "index".into(),
            ),
            "list_literal" | "set_or_map_literal" => {
                let list = n.kind() == "list_literal";
                if let Some(args) = children(n).find(|v| v.kind() == "type_arguments") {
                    let types = children(args)
                        .filter(|v| v.kind() == "type")
                        .map(|v| ty(text, v))
                        .collect::<Option<Vec<_>>>()?;
                    let name = match (list, types.len()) {
                        (true, 1) => "List",
                        (false, 1) => "Set",
                        (false, 2) => "Map",
                        _ => return None,
                    };
                    let mut t = Ty::named(name);
                    t.1 = types;
                    Expr::Known(t)
                } else if list && n.named_child_count() <= 16 {
                    Expr::Sequence(
                        "List".into(),
                        children(n)
                            .map(|v| self.expr(text, v, facts, d))
                            .collect::<Option<_>>()?,
                    )
                } else {
                    return None;
                }
            }
            "cascade" => return self.expr(text, n.named_child(0)?, facts, d),
            "cascade_selector" => Expr::Field(
                self.expr(text, codegraph_dart_syntax::cascade_receiver(n)?, facts, d)?,
                raw(text, n).into(),
            ),
            "cascade_call_expression" => {
                let object = self.expr(text, codegraph_dart_syntax::cascade_receiver(n)?, facts, d);
                let site = codegraph_dart_syntax::target(text, n)?.0;
                Expr::Invoke {
                    site: coordinates(text, site),
                    object,
                    args: vec![],
                    types: vec![],
                }
            }
            "this" if !self.owner.is_empty() => Expr::Known(Ty::named(&self.owner)),
            "conditional_expression" => Expr::Join(
                self.expr(text, n.child_by_field_name("consequence")?, facts, d)?,
                self.expr(text, n.child_by_field_name("alternative")?, facts, d)?,
            ),
            "unary_expression" if field(text, n, "operator") == Some("-") => {
                return self.expr(text, children(n).last()?, facts, d);
            }
            "unary_expression" if n.named_child_count() == 1 => {
                return self.expr(text, n.named_child(0)?, facts, d);
            }
            "parenthesized_expression" | "null_assertion_expression" => {
                return self.expr(text, n.named_child(0)?, facts, d);
            }
            "await_expression" => Expr::Propagate(self.expr(text, n.named_child(0)?, facts, d)?),
            "member_expression" | "null_aware_member_expression" => {
                let obj = n.child_by_field_name("object")?;
                let name = field(text, n, "property")?;
                if obj.kind() == "identifier" && !self.bound(raw(text, obj)) {
                    let label = raw(text, obj);
                    if label == "double"
                        && matches!(
                            name,
                            "infinity" | "negativeInfinity" | "nan" | "maxFinite" | "minPositive"
                        )
                    {
                        return facts.push(Expr::Known(Ty::named("double")));
                    }
                    if math_constant(name) {
                        return facts.push(Expr::Imported("math".into(), raw(text, n).into()));
                    }
                }
                if raw(text, obj) == "this" && !self.owner.is_empty() {
                    let key = facts.push(Expr::Known(Ty::named(&self.owner)))?;
                    return facts.push(Expr::Field(key, name.into()));
                }
                if name
                    .trim_start_matches(['_', '$'])
                    .starts_with(char::is_uppercase)
                    && obj.kind() == "identifier"
                {
                    Expr::Known(Ty::named(raw(text, n)))
                } else {
                    Expr::Field(self.expr(text, obj, facts, d)?, name.into())
                }
            }
            "call_expression"
            | "new_expression"
            | "const_object_expression"
            | "constructor_invocation" => {
                if let Some(t) = constructor(text, n) {
                    Expr::Known(t)
                } else {
                    let function = n.child_by_field_name("function")?;
                    let f = codegraph_dart_syntax::untyped(function)?;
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
                        let object = if let Some(o) = f.child_by_field_name("object") {
                            self.expr(text, o, facts, d)
                        } else if (facts.field_bases.contains_key(&self.owner)
                            || facts.extensions.contains_key(&self.owner))
                            && f.kind() == "identifier"
                            && !self.bound(raw(text, f))
                        {
                            facts.push(Expr::Known(Ty::named(&self.owner)))
                        } else {
                            None
                        };
                        let types = function
                            .child_by_field_name("type_arguments")
                            .into_iter()
                            .flat_map(children)
                            .map(|v| ty(text, v).unwrap_or_default())
                            .collect();
                        let args = n
                            .child_by_field_name("arguments")
                            .into_iter()
                            .flat_map(children)
                            .take(8)
                            .map(|v| {
                                if raw(text, site) == "map" && v.kind() == "function_expression" {
                                    return self.mapped(text, v, object?, facts, d);
                                }
                                self.expr(text, v, facts, d.min(3))
                            })
                            .collect();
                        Expr::Invoke {
                            site: coordinates(text, site),
                            object,
                            args,
                            types,
                        }
                    }
                }
            }
            _ => return None,
        };
        facts.push(expr)
    }
    // Evaluate a simple map closure against the input element. Do not
    // evaluate its enclosing call again while resolving the callback.
    fn mapped(&self, text: &str, n: Node, object: Key, facts: &mut Facts, d: u8) -> Option<Key> {
        let params = n.child_by_field_name("parameters")?;
        let body = n.child_by_field_name("body")?;
        if params.named_child_count() != 1 || !raw(text, body).trim_start().starts_with("=>") {
            return None;
        }
        let param = params.named_child(0)?;
        let name = field(text, param, "name").or_else(|| Some(raw(text, param.named_child(0)?)))?;
        let mut scope = Scope::new(&self.owner);
        let item = facts.push(Expr::Project(object, "element".into()));
        scope.locals.vars.insert(name, item);
        let value = scope.expr(text, body.named_child(0)?, facts, d.min(5))?;
        facts.push(Expr::Project(value, "factory".into()))
    }
    fn callback_parameter(&self, text: &str, n: Node, facts: &mut Facts) -> Option<Key> {
        let params = n.parent()?;
        let closure = params.parent()?;
        let arg = if let Some(entry) = closure.parent().filter(|p| {
            p.kind() == "map_element" && p.child_by_field_name("value") == Some(closure)
        }) {
            entry.parent()?
        } else {
            closure
        };
        let parent = arg.parent()?;
        if parent.kind() == "named_argument" && closure.kind() == "function_expression" {
            let label = raw(text, parent.named_child(0)?)
                .trim_end_matches(':')
                .trim();
            let parameter = children(params)
                .filter(|p| p.kind() == "formal_parameter")
                .position(|p| p == n)?;
            let invocation = parent.parent()?.parent()?;
            let call = if let Some(t) = constructor(text, invocation) {
                let site = codegraph_dart_syntax::target(text, invocation)?.0;
                let types = t.1.clone();
                let object = facts.push(Expr::Known(t));
                facts.push(Expr::Invoke {
                    site: coordinates(text, site),
                    object,
                    args: vec![],
                    types,
                })?
            } else {
                self.expr(text, invocation, facts, 8)?
            };
            return facts.push(Expr::NamedCallback {
                call,
                label: label.to_owned(),
                parameter,
            });
        }
        let args = parent;
        if closure.kind() != "function_expression" || args.kind() != "arguments" {
            return None;
        }
        let argument = children(args)
            .filter(|v| v.kind() != "comment")
            .position(|v| v == arg)?;
        let parameter = children(params)
            .filter(|v| v.kind() == "formal_parameter")
            .position(|v| v == n)?;
        let call = self.expr(text, args.parent()?, facts, 6)?;
        if !matches!(facts.expressions.get(call as usize)?, Expr::Invoke { .. }) {
            return None;
        }
        facts.push(Expr::Callback {
            call,
            argument,
            parameter,
        })
    }
    pub fn visit(&mut self, text: &'a str, n: Node, facts: &mut Facts) {
        self.locals.advance(n.start_byte());
        promotions::at(text, n, |name, ty, end, declared| {
            if declared || self.bound(name) {
                let key = facts.push(Expr::Known(ty));
                self.locals.bind(n.start_byte(), name, key, end);
                self.locals.advance(n.start_byte());
            }
        });
        if n.kind() == "for_statement"
            && let Some(name) = field(text, n, "name")
            && let Some(value) = n.child_by_field_name("value")
        {
            let key = if field(text, value, "property") == Some("values")
                && let Some(owner) = field(text, value, "object")
                && owner.starts_with(char::is_uppercase)
                && !self.bound(owner)
            {
                facts.push(Expr::Unit(owner.into()))
            } else {
                self.expr(text, value, facts, 16)
                    .and_then(|k| facts.push(Expr::Project(k, "element".into())))
            };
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
            self.known(t, facts)
        } else if n.kind() == "formal_parameter" {
            self.callback_parameter(text, n, facts)
        } else {
            let value = n.child_by_field_name(if assign { "right" } else { "value" });
            let rhs = value.and_then(|v| self.expr(text, v, facts, 20));
            match field(text, n, "operator").and_then(|op| op.strip_suffix('=')) {
                Some(op @ ("+" | "-" | "*" | "/" | "%" | "~/")) if assign => self
                    .locals
                    .vars
                    .get(name)
                    .copied()
                    .flatten()
                    .and_then(|k| facts.push(Expr::Binary(k, op.into(), rhs))),
                _ => rhs,
            }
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
    pub fn receiver(
        &self,
        text: &str,
        n: Node,
        facts: &mut Facts,
        old: Receiver,
        imports: &[Import],
    ) -> Receiver {
        if let Some(obj) = codegraph_dart_syntax::cascade_receiver(n) {
            return self
                .expr(text, obj, facts, 20)
                .map_or(Receiver::Unknown, |k| {
                    Receiver::Inferred(k, Frontend::named("Dart"))
                });
        }
        if matches!(&old,Receiver::Named(name) if name.contains('.')) {
            return old;
        }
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
            && (raw(text, o)
                .trim_start_matches(['_', '$'])
                .starts_with(char::is_uppercase)
                || imports.iter().any(|i| i.alias == raw(text, o)))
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
    pub(super) apis: external::Summaries<'a>,
    pub paths: &'a HashMap<PathBuf, usize>,
    pub names: &'a HashMap<String, Vec<Id>>,
}
impl DartRules<'_> {
    fn field_value(&self, t: &Ty, name: &str) -> Option<Ty> {
        use inference::Rules;
        let mut child = t.clone();
        for _ in 0..24 {
            let Some((i, owner)) = self.declaration(&child) else {
                return self.external_member(&child, name);
            };
            let module = &self.graph.files[i];
            let facts = module.facts.as_ref()?;
            let (vars, fields) = facts.fields.get(&owner)?;
            let env = vars.iter().cloned().zip(child.1).collect();
            let read = |file, field: &Ty, env: &inference::Bindings| {
                if name.starts_with('_')
                    && library_id(self.graph, t.2, self.paths)
                        != library_id(self.graph, file, self.paths)
                {
                    return None;
                }
                field.instantiate(file, env, &mut 64)
            };
            if let Some(field) = fields.get(name) {
                return read(i, field, &env);
            }
            for mix in module
                .language
                .dart_scope
                .as_ref()?
                .mixins
                .get(&owner)
                .into_iter()
                .flatten()
                .rev()
            {
                if let Some((j, base)) =
                    libraries::declaration(self.graph, self.paths, i, &mix.name)
                    && let Some((params, fields)) =
                        self.graph.files[j].facts.as_ref()?.fields.get(&base)
                    && let Some(field) = fields.get(name)
                {
                    let mut args = inference::Bindings::new();
                    for (param, arg) in params.iter().zip(&mix.arguments) {
                        args.insert(param.clone(), Ty::named(arg).instantiate(i, &env, &mut 64)?);
                    }
                    return read(j, field, &args);
                }
            }
            child = facts
                .field_bases
                .get(&owner)?
                .instantiate(i, &env, &mut 64)?;
            self.fill_defaults(&mut child, &mut 64)?;
        }
        None
    }

    // An extension may target an external superclass or implemented interface.
    fn external_bases(&self, t: &Ty) -> Vec<Ty> {
        use inference::Rules;
        let mut result = vec![];
        let mut child = t.clone();
        for _ in 0..24 {
            let Some((i, owner)) = self.declaration(&child) else {
                result.push(child);
                break;
            };
            let module = &self.graph.files[i];
            if let Some(interfaces) = module
                .language
                .dart_scope
                .as_ref()
                .and_then(|s| s.interfaces.get(&owner))
            {
                for interface in interfaces.iter().take(16) {
                    let ty = Ty::named(interface).with_origin(i);
                    if self.declaration(&ty).is_none() {
                        result.push(ty);
                    }
                }
            }
            let Some(base) = module
                .facts
                .as_ref()
                .and_then(|f| f.field_bases.get(&owner))
            else {
                break;
            };
            child = base.clone().with_origin(i);
        }
        result
    }

    fn math_import(&self, file: usize, prefix: &str, name: &str) -> bool {
        self.graph.files[library_id(self.graph, file, self.paths)]
            .language
            .dart_imports
            .iter()
            .any(|i| {
                i.uri == "dart:math"
                    && i.spec.starts_with("import_specification ")
                    && i.alias == prefix
                    && visible(&i.spec, name)
            })
            && self.candidates(file, prefix, name).is_empty()
    }
    fn external_member(&self, t: &Ty, name: &str) -> Option<Ty> {
        self.sdk_member(t, name, None)
    }
    // External classes have no local declaration. Require a shared import
    // for the receiver and extension, except for implicitly imported core types.
    fn external_type(&self, src: usize, ext: usize, label: &str, name: &str) -> bool {
        if let Some(a) = self.external(src, label) {
            return matches!(a, codegraph_model::dart::External::Class { .. })
                && Some(a) == self.external(ext, name);
        }
        if label != name {
            return false;
        }
        if matches!(
            name,
            "List" | "Set" | "Map" | "Iterable" | "String" | "int" | "num" | "double" | "bool"
        ) {
            return true;
        }
        let imports = |file| {
            &self.graph.files[library_id(self.graph, file, self.paths)]
                .language
                .dart_imports
        };
        let allowed = |v: &&Import| {
            v.alias.is_empty()
                && v.path.is_none()
                && v.spec.starts_with("import_specification ")
                && (v.uri.starts_with("package:") || v.uri.starts_with("dart:"))
                && visible(&v.spec, name)
        };
        imports(src)
            .iter()
            .filter(allowed)
            .any(|a| imports(ext).iter().filter(allowed).any(|b| a.uri == b.uri))
    }
    fn candidates(&self, file: usize, prefix: &str, name: &str) -> Vec<usize> {
        libraries::sources(self.graph, self.paths, file, prefix, name)
    }
}
fn math_constant(name: &str) -> bool {
    matches!(
        name,
        "e" | "ln2" | "ln10" | "log2e" | "log10e" | "pi" | "sqrt1_2" | "sqrt2"
    )
}
impl inference::Rules for DartRules<'_> {
    fn associated(&self, file: usize, owner: &str, name: &str) -> Option<Ty> {
        self.field_value(&Ty::named(owner).with_origin(file), name)
            .or_else(|| {
                let base = self.graph.files[file]
                    .facts
                    .as_ref()?
                    .extensions
                    .get(owner)?;
                self.external_member(&Ty::named(base).with_origin(file), name)
            })
            .or_else(|| self.imported(file, "field", name))
            .or_else(|| {
                math_constant(name)
                    .then(|| self.imported(file, "math", name))
                    .flatten()
            })
    }
    fn imported(&self, file: usize, mode: &str, name: &str) -> Option<Ty> {
        if mode == "math" {
            let (prefix, key) = name.split_once('.').unwrap_or(("", name));
            if math_constant(key) && self.math_import(file, prefix, key) {
                return Some(Ty::named("double").with_origin(file));
            }
            // A static field such as Constants.e can share a dart:math name.
            return if prefix.is_empty() {
                None
            } else {
                self.field_value(&Ty::named(prefix).with_origin(file), key)
            };
        }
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
        if mode == "field" {
            return ty.instantiate(file, &Default::default(), &mut 64);
        }
        let arg = match (ty.0.as_str(), mode) {
            ("Provider" | "StateProvider", "value")
            | ("NotifierProvider" | "StateNotifierProvider", "notifier") => 0,
            ("NotifierProvider" | "StateNotifierProvider", "value") => 1,
            _ => return None,
        };
        Some(ty.1.get(arg)?.clone().with_origin(file))
    }
    fn declaration(&self, t: &Ty) -> Option<(usize, String)> {
        libraries::declaration(self.graph, self.paths, t.2, &t.0)
    }
    fn field_declaration(&self, t: &Ty, name: &str) -> Option<(usize, String)> {
        let (file, owner) = self.declaration(t)?;
        self.graph.files[file]
            .facts
            .as_ref()?
            .fields
            .get(&owner)?
            .1
            .contains_key(name)
            .then_some((file, owner))
    }
    fn method(&self, t: &Ty, name: &str) -> Option<Id> {
        libraries::member(
            self.graph,
            self.paths,
            self.declaration(t)?,
            false,
            self.names.get(name)?,
        )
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
        if !ids.iter().any(|&id| {
            self.graph.files[id.0]
                .facts
                .as_ref()
                .is_some_and(|f| f.extensions.contains_key(&self.graph.function(id).owner))
        }) {
            return None;
        }
        let origin = self.declaration(t);
        let bases = self.external_bases(t);
        if bases.iter().any(|ty| matches!(self.external(ty.2,&ty.0),Some(codegraph_model::dart::External::Class{members,..}) if members.contains_key(&c.name))) {return None;}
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
                    let expected = self.declaration(&Ty::named(base).with_origin(id.0));
                    let compatible = if expected.is_some() {
                        expected == origin
                    } else {
                        bases.iter().any(|ty| {
                            base.rsplit('.').next() == ty.0.rsplit('.').next()
                                && self.external_type(ty.2, id.0, &ty.0, base)
                        })
                    };
                    let Some(facts) = self.graph.files[id.0].facts.as_ref() else {
                        return false;
                    };
                    let matches_types = facts
                        .returns
                        .get(&id.1)
                        .and_then(|s| s.owner.as_ref())
                        .is_none_or(|pattern| {
                            if pattern.1.is_empty() {
                                return true;
                            }
                            let Some((vars, _)) = facts.fields.get(owner) else {
                                return false;
                            };
                            pattern.1.len() == t.1.len()
                                && pattern.1.iter().zip(&t.1).all(|(param, arg)| {
                                    vars.contains(&param.0)
                                        || self.compatible(&param.clone().with_origin(id.0), arg)
                                })
                        });
                    compatible
                        && matches_types
                        && self.candidates(from.0, "", owner).contains(&id.0)
                })
        }))
    }
    fn deref<'a>(&self, t: &'a Ty) -> &'a Ty {
        t
    }
    fn fill_defaults(&self, t: &mut Ty, budget: &mut usize) -> Option<()> {
        if t.1.is_empty()
            && let Some((file, name)) = self.declaration(t)
            && let Some(bounds) = self.graph.files[file]
                .language
                .dart_scope
                .as_ref()?
                .bounds
                .get(&name)
        {
            *budget = budget.checked_sub(bounds.len())?;
            t.1 = bounds
                .iter()
                .map(|name| Ty::named(name).with_origin(file))
                .collect();
        }
        Some(())
    }
    fn inherited_receiver(&self, receiver: &Ty, target: Id) -> Option<Ty> {
        let name = &self.graph.function(target).owner;
        let mut current = receiver.clone();
        for _ in 0..24 {
            let (file, class) = self.declaration(&current)?;
            if file == target.0 && &class == name {
                return Some(current);
            }
            current = self.parent_type(&current)?;
        }
        None
    }
    fn named_callback(&self, t: &Ty, call: &Call, label: &str, parameter: usize) -> Option<Ty> {
        self.sdk_member(t, &call.name, Some((label, parameter)))
    }
    fn binary(&self, left: &Ty, op: &str, right: Option<&Ty>) -> Option<Ty> {
        if self.declaration(left).is_some() {
            return None;
        }
        let result = match left.0.as_str() {
            "double" => {
                if op == "~/" {
                    "int"
                } else {
                    "double"
                }
            }
            "int" | "num" if op == "/" => "double",
            "int" | "num" if op == "~/" => "int",
            "int" | "num" => match right?.0.as_str() {
                "double" => "double",
                "int" if left.0 == "int" => "int",
                "int" | "num" => "num",
                _ => return None,
            },
            _ => return self.external_member(left, &format!("operator {op}")),
        };
        Some(Ty::named(result).with_origin(left.2))
    }
    fn project(&self, t: &Ty, op: &str) -> Option<Ty> {
        if op == "factory" {
            return Some(Ty("Function".into(), vec![t.clone()], t.2));
        }
        let mut base = t.clone();
        for _ in 0..16 {
            if matches!(
                base.0.as_str(),
                "Iterable" | "List" | "Set" | "Map" | "MapEntry" | "Iterator"
            ) {
                break;
            }
            if !matches!(
                op,
                "element" | "first" | "last" | "single" | "index" | "reversed" | "iterator"
            ) {
                return None;
            }
            base = self.parent_type(&base)?;
        }
        let t = &base;
        if self.declaration(t).is_some() {
            return None;
        }
        match (t.0.as_str(), op) {
            ("List" | "Set" | "Iterable", "element" | "first" | "last" | "single")
            | ("List", "index") => t.1.first().cloned(),
            ("Map", "index") => t.1.get(1).cloned(),
            ("List" | "Set" | "Iterable", "iterator") => {
                Some(Ty("Iterator".into(), vec![t.1.first()?.clone()], t.2))
            }
            ("Iterator", "current") => t.1.first().cloned(),
            ("List", "reversed") => Some(Ty("Iterable".into(), vec![t.1.first()?.clone()], t.2)),
            ("Map", "entries") if t.1.len() == 2 => Some(Ty(
                "Iterable".into(),
                vec![Ty("MapEntry".into(), t.1.clone(), t.2)],
                t.2,
            )),
            ("MapEntry", "key" | "value") => t.1.get(usize::from(op == "value")).cloned(),
            ("Map", "keys" | "values") => Some(Ty(
                "Iterable".into(),
                vec![t.1.get(usize::from(op == "values"))?.clone()],
                t.2,
            )),
            _ => None,
        }
    }
    fn external_field(&self, t: &Ty, name: &str) -> Option<Ty> {
        if self.declaration(t).is_some() {
            return self.field_value(t, name).or_else(|| self.project(t, name));
        }
        self.project(t, name)
            .or_else(|| self.external_member(t, name))
    }
    fn callback(
        &self,
        from: Id,
        c: &Call,
        receiver: Option<&Ty>,
        types: &[Ty],
        pos: (usize, usize),
        argument: &mut dyn FnMut(usize) -> Option<Ty>,
    ) -> Option<Ty> {
        if let Some(t) = receiver {
            if t.0 == "Map" && c.name == "forEach" && pos.0 == 0 {
                return t.1.get(pos.1).cloned();
            }
            if pos == (0, 0)
                && matches!(
                    c.name.as_str(),
                    "map"
                        | "where"
                        | "forEach"
                        | "any"
                        | "every"
                        | "firstWhere"
                        | "lastWhere"
                        | "singleWhere"
                        | "expand"
                        | "removeWhere"
                        | "retainWhere"
                )
            {
                return self.project(t, "element");
            }
        }
        let mut result = self.external_callback(from.0, c, types, pos, argument)?;
        self.fill_defaults(&mut result, &mut 64)?;
        Some(result)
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
    fn uses_argument(&self, name: &str) -> bool {
        name == "map"
    }
    fn intrinsic(
        &self,
        file: usize,
        c: &Call,
        object: Option<&Ty>,
        argument: Option<Ty>,
        types: &[Ty],
    ) -> Option<Ty> {
        if matches!(
            c.name.as_str(),
            "acos" | "asin" | "atan" | "atan2" | "cos" | "exp" | "log" | "sin" | "sqrt" | "tan"
        ) {
            let prefix = match &c.receiver {
                Receiver::Local => Some(""),
                Receiver::Named(prefix) => Some(prefix.as_str()),
                _ => None,
            };
            if prefix.is_some_and(|p| self.math_import(file, p, &c.name)) {
                return Some(Ty::named("double").with_origin(file));
            }
        }
        let t = object?;
        let Some(item) = self.project(t, "element") else {
            return self.external_member(t, &c.name);
        };
        let (container, item) = match c.name.as_str() {
            "firstWhere" | "lastWhere" | "singleWhere" | "elementAt" | "removeAt"
            | "removeLast" | "reduce" => return Some(item),
            "map" if types.is_empty() => {
                let closure = argument.filter(|v| v.0 == "Function")?;
                ("Iterable", closure.1.into_iter().next()?)
            }
            "toList" => ("List", item),
            "toSet" => ("Set", item),
            "where" | "skip" | "take" | "whereType" | "map" | "expand" | "followedBy"
            | "skipWhile" | "takeWhile" | "cast" => {
                let item = if matches!(c.name.as_str(), "whereType" | "map" | "expand" | "cast") {
                    types
                        .first()?
                        .instantiate(file, &Default::default(), &mut 64)?
                } else {
                    item
                };
                ("Iterable", item)
            }
            _ => return None,
        };
        Some(Ty(container.into(), vec![item], file))
    }
}
