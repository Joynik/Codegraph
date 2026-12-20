//! TypeScript and JavaScript lowering. Framework-specific syntax is converted
//! into ordinary imports, named scopes, expression facts and argument slots.
use codegraph_api::{Frontend, Receiver, single};
use codegraph_core::graph::{inference::*, *};
use codegraph_project::language;
use codegraph_script_bindings::js_binds;
use codegraph_typescript_project::Mapping;
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};

use codegraph_syntax::{ancestors, field, raw};
use tree_sitter::Node;
type Scopes = HashMap<usize, usize>;

use codegraph_typescript_syntax::{arg, body, children, dynamic, ty, ungroup};
pub use codegraph_typescript_syntax::{react, test_title};
fn lazy(m: &Module, text: &str, n: Node) -> Option<(String, String)> {
    if react(&m.imports, field(text, n, "function")?)? != "lazy" {
        return None;
    }
    let load = body(arg(n)?)?;
    if let Some(source) = dynamic(text, load) {
        return Some((source, "default".into()));
    }
    let then = load.child_by_field_name("function")?;
    if field(text, then, "property")? != "then" {
        return None;
    }
    let source = dynamic(text, then.child_by_field_name("object")?)?;
    let cb = arg(load)?;
    let param = cb
        .child_by_field_name("parameter")
        .or_else(|| cb.child_by_field_name("parameters")?.named_child(0))?;
    let obj = body(cb)?;
    if obj.kind() != "object" || obj.named_child_count() != 1 {
        return None;
    }
    let pair = obj.named_child(0)?;
    let v = pair.child_by_field_name("value")?;
    if field(text, pair, "key")? != "default" || field(text, v, "object")? != raw(text, param) {
        return None;
    }
    Some((source, field(text, v, "property")?.into()))
}

fn prop(text: &str, n: Node, scopes: &Scopes, value: &str) -> Option<(usize, String)> {
    let (name, member) = value.split_once('.').unwrap_or((value, ""));
    for a in ancestors(n) {
        let Some(params) = a
            .child_by_field_name("parameters")
            .or_else(|| a.child_by_field_name("parameter"))
        else {
            continue;
        };
        if !js_binds(text, params, name) {
            continue;
        }
        let scope = *scopes
            .get(&a.id())
            .or_else(|| scopes.get(&a.parent()?.id()))?;
        let first = if params.kind() == "formal_parameters" {
            params.named_child(0)?
        } else {
            params
        };
        let pat = first.child_by_field_name("pattern").unwrap_or(first);
        if pat.kind() == "object_pattern" && member.is_empty() {
            for item in children(pat) {
                if raw(text, item) == name {
                    return Some((scope, name.into()));
                }
                if field(text, item, "value") == Some(name) {
                    return Some((scope, field(text, item, "key")?.into()));
                }
            }
        }
        if raw(text, pat) == name && !member.is_empty() {
            return Some((scope, member.into()));
        }
        return None;
    }
    None
}

#[derive(Default)]
pub struct Builder<'a> {
    pub facts: Facts,
    cache: HashMap<usize, Option<Key>>,
    vars: ScopeIndex<'a, Node<'a>>,
    renders: HashMap<usize, usize>,
}
impl<'a> Builder<'a> {
    pub fn observe(
        &mut self,
        m: &mut Module,
        text: &'a str,
        n: Node<'a>,
        scopes: &Scopes,
        def: bool,
    ) {
        if def {
            let fun = n.child_by_field_name("value").unwrap_or(n);
            if let Some(output) = field(text, fun, "return_type").and_then(|s| ty(s, 0)) {
                self.facts.returns.insert(
                    m.functions.len(),
                    Signature {
                        output,
                        ..Default::default()
                    },
                );
            }
        }
        match n.kind() {
            "program" | "statement_block" | "for_statement" => {
                self.vars.advance(n.start_byte());
                self.vars.enter(n, n.end_byte(), None)
            }
            "for_in_statement"
            | "catch_clause"
            | "function_declaration"
            | "function_expression"
            | "arrow_function"
            | "method_definition"
            | "generator_function"
            | "generator_function_declaration" => {
                let guard = n
                    .child_by_field_name("parameters")
                    .or_else(|| n.child_by_field_name("parameter"))
                    .or_else(|| n.child_by_field_name("left"));
                self.vars.advance(n.start_byte());
                self.vars.enter(n, n.end_byte(), guard);
            }
            "assignment_expression" | "augmented_assignment_expression" => {
                let Some(left) = n
                    .child_by_field_name("left")
                    .filter(|v| v.kind() == "identifier")
                else {
                    return;
                };
                let name = raw(text, left);
                self.vars.advance(n.start_byte());
                self.vars
                    .assign(name, n, |p| js_binds(text, p, name), |v| v.id());
            }
            "variable_declarator" => {
                self.vars.advance(n.start_byte());
                let Some(name) = field(text, n, "name") else {
                    return;
                };
                if let Some(value) = n.child_by_field_name("value")
                    && !self.vars.scopes().any(|a| a.kind() == "statement_block")
                    && let Some(import) = lazy(m, text, value)
                {
                    m.imports.insert(name.into(), import);
                }
                let block = self.vars.scopes().find(|a| {
                    matches!(a.kind(), "program" | "statement_block")
                        || (a.kind() == "for_statement"
                            && n.parent()
                                .is_some_and(|p| p.kind() == "lexical_declaration"))
                });
                if let Some(block) = block {
                    self.vars.declare(block.id(), name, n);
                }
            }
            "class_declaration" | "interface_declaration" => {
                if let Some(name) = field(text, n, "name") {
                    self.facts.fields.entry(name.into()).or_default();
                }
            }
            "public_field_definition" | "property_signature" => {
                if let Some(owner) = ancestors(n).find_map(|a| {
                    matches!(a.kind(), "class_declaration" | "interface_declaration")
                        .then(|| field(text, a, "name"))
                        .flatten()
                }) && let Some(name) = field(text, n, "name")
                    && let Some(value) = field(text, n, "type").and_then(|s| ty(s, 0))
                {
                    self.facts
                        .fields
                        .entry(owner.into())
                        .or_default()
                        .1
                        .insert(name.into(), value);
                }
            }
            "return_statement" => {
                if let Some(obj) = n.named_child(0).filter(|o| o.kind() == "object")
                    && let Some(fun) = ancestors(n).find(|a| {
                        matches!(
                            a.kind(),
                            "function_declaration" | "arrow_function" | "function_expression"
                        )
                    })
                    && let Some(&index) = scopes
                        .get(&fun.id())
                        .or_else(|| scopes.get(&fun.parent()?.id()))
                    && m.functions[index].name.starts_with("use")
                    && n.parent() == fun.child_by_field_name("body")
                {
                    let members = self.facts.members.entry(index).or_default();
                    for item in children(obj) {
                        if item.kind() == "shorthand_property_identifier" {
                            members.insert(raw(text, item).into(), raw(text, item).into());
                        } else if let (Some(k), Some(v)) =
                            (field(text, item, "key"), field(text, item, "value"))
                            && v.chars().all(|c| c.is_alphanumeric() || "_$".contains(c))
                        {
                            members.insert(k.into(), v.into());
                        }
                    }
                }
            }
            _ => {}
        }
    }
    // import() returns a promise. Only the awaited value is a namespace.
    fn namespace(&self, text: &str, n: Node) -> Option<String> {
        let mut value = ungroup(n);
        if value.kind() == "identifier" {
            let name = raw(text, value);
            for a in ancestors(n) {
                if let Some(params) = a
                    .child_by_field_name("parameters")
                    .or_else(|| a.child_by_field_name("parameter"))
                    && js_binds(text, params, name)
                {
                    return None;
                }
                if matches!(a.kind(), "statement_block" | "program" | "for_statement")
                    && let Some(v) = self.vars.get(a.id(), name)
                {
                    if v.end_byte() > n.start_byte()
                        || field(text, v.parent()?, "kind") != Some("const")
                    {
                        return None;
                    }
                    value = ungroup(v.child_by_field_name("value")?);
                    break;
                }
            }
        }
        if value.kind() != "await_expression" {
            return None;
        }
        dynamic(text, ungroup(value.named_child(0)?))
    }
    #[allow(clippy::too_many_arguments)]
    pub fn call(
        &mut self,
        m: &Module,
        text: &str,
        n: Node<'a>,
        from: usize,
        scopes: &Scopes,
        r: &mut Receiver,
        callback: bool,
        render: bool,
    ) -> bool {
        let pos = m.functions[from].calls.len();
        if render {
            self.renders.insert(n.id(), pos);
            for attr in children(n) {
                if attr.kind() == "jsx_expression"
                    && let Some(spread) =
                        attr.named_child(0).filter(|a| a.kind() == "spread_element")
                    && let Some(obj) = spread.named_child(0).filter(|a| a.kind() == "object")
                {
                    for item in
                        children(obj).filter(|i| i.kind() == "shorthand_property_identifier")
                    {
                        let name = raw(text, item);
                        if let Some(origin) = prop(text, item, scopes, name) {
                            self.facts.flow.passes.push(forwarding::Pass {
                                caller: from,
                                call: pos,
                                slot: name.into(),
                                argument: Some(pos),
                                forwarded: Some(origin),
                            });
                        }
                    }
                } else if attr.kind() == "jsx_attribute"
                    && let Some(slot) = attr.named_child(0)
                    && attr
                        .named_child(1)
                        .and_then(|v| v.named_child(0))
                        .is_some_and(|v| {
                            matches!(v.kind(), "arrow_function" | "function_expression")
                        })
                {
                    self.facts.flow.passes.push(forwarding::Pass {
                        caller: from,
                        call: pos,
                        slot: raw(text, slot).into(),
                        argument: None,
                        forwarded: None,
                    });
                }
            }
            return false;
        }
        if callback {
            if let Some(attr) = n
                .parent()
                .and_then(|v| v.parent())
                .filter(|a| a.kind() == "jsx_attribute")
                && let Some(slot) = attr.named_child(0)
                && let Some(&call) = attr.parent().and_then(|a| self.renders.get(&a.id()))
            {
                self.facts.flow.passes.push(forwarding::Pass {
                    caller: from,
                    call,
                    slot: raw(text, slot).into(),
                    argument: Some(pos),
                    forwarded: prop(text, n, scopes, raw(text, n)),
                });
            }
            return true;
        }
        if *r != Receiver::Unknown {
            return false;
        }
        let Some(fun) = n.child_by_field_name("function") else {
            return false;
        };
        if matches!(fun.kind(), "identifier" | "member_expression")
            && let Some((scope, slot)) = prop(text, n, scopes, raw(text, fun))
            && m.functions[scope].name.starts_with(char::is_uppercase)
        {
            *r = Receiver::Forwarded;
            self.facts.flow.uses.push((from, pos, scope, slot));
            return true;
        }
        if let Some(obj) = fun.child_by_field_name("object") {
            if let Some(src) = self.namespace(text, obj)
                && let Some(key) = field(text, fun, "property")
            {
                *r = Receiver::Imported(src, key.into());
            } else if let Some(k) = self.expr(m, text, obj, 0) {
                *r = Receiver::Inferred(k, Frontend::named("TypeScript"))
            }
        }
        false
    }
    fn expr(&mut self, m: &Module, text: &str, n: Node<'a>, depth: u8) -> Option<Key> {
        if depth >= 24 {
            return None;
        }
        if let Some(key) = self.cache.get(&n.id()) {
            return *key;
        }
        let key = self.lower(m, text, n, depth + 1);
        self.cache.insert(n.id(), key);
        key
    }
    fn lower(&mut self, m: &Module, text: &str, n: Node<'a>, d: u8) -> Option<Key> {
        let expr = match n.kind() {
            "identifier" => {
                let name = raw(text, n);
                for a in ancestors(n) {
                    if matches!(a.kind(), "statement_block" | "program" | "for_statement")
                        && let Some(v) = self.vars.get(a.id(), name)
                    {
                        if v.end_byte() > n.start_byte() {
                            return None;
                        }
                        if let Some(write) = self
                            .vars
                            .last_write(v.id(), |w| w.end_byte() <= n.start_byte())
                        {
                            // Only a definite assignment in the same lexical block replaces
                            // the initializer. Conditional writes invalidate stale evidence.
                            if write.kind() != "assignment_expression"
                                || !write.parent().is_some_and(|p| {
                                    p.kind() == "expression_statement" && p.parent() == Some(a)
                                })
                            {
                                return None;
                            }
                            return self.expr(m, text, write.child_by_field_name("right")?, d);
                        }
                        if let Some(hint) = field(text, v, "type") {
                            return self.facts.push(Expr::Known(ty(hint, 0)?));
                        }
                        return self.expr(m, text, v.child_by_field_name("value")?, d);
                    }
                    if let Some(params) = a
                        .child_by_field_name("parameters")
                        .or_else(|| a.child_by_field_name("parameter"))
                    {
                        let mut items = children(params);
                        let param = if params.kind() == "identifier" {
                            Some(params)
                        } else {
                            items.find(|p| field(text, *p, "pattern") == Some(name))
                        };
                        if let Some(p) =
                            param.filter(|p| p.kind() != "identifier" || raw(text, *p) == name)
                        {
                            if let Some(hint) = field(text, p, "type") {
                                return self.facts.push(Expr::Known(ty(hint, 0)?));
                            }
                            if params.kind() == "formal_parameters"
                                && params.named_child(0) != Some(p)
                            {
                                return None;
                            }
                            let call = a.parent()?.parent()?;
                            let fun = call.child_by_field_name("function")?;
                            if !matches!(
                                field(text, fun, "property")?,
                                "map"
                                    | "forEach"
                                    | "filter"
                                    | "find"
                                    | "some"
                                    | "every"
                                    | "flatMap"
                            ) {
                                return None;
                            }
                            let k = self.expr(m, text, fun.child_by_field_name("object")?, d)?;
                            return self.facts.push(Expr::Project(k, "item".into()));
                        }
                    }
                    if codegraph_script_bindings::loop_binding(text, a, name) {
                        if field(text, a, "operator") != Some("of")
                            || field(text, a, "left") != Some(name)
                        {
                            return None;
                        }
                        let k = self.expr(m, text, a.child_by_field_name("right")?, d)?;
                        return self.facts.push(Expr::Project(k, "item".into()));
                    }
                }
                return None;
            }
            "this" => Expr::Known(Ty::named(ancestors(n).find_map(|a| {
                if a.kind() == "class_declaration" {
                    field(text, a, "name")
                } else {
                    None
                }
            })?)),
            "new_expression" => Expr::Known(Ty::named(field(text, n, "constructor")?)),
            "await_expression" => Expr::Propagate(self.expr(m, text, n.named_child(0)?, d)?),
            "as_expression" => Expr::Known(ty(raw(text, n.named_child(1)?), 0)?),
            "parenthesized_expression" | "non_null_expression" => {
                return self.expr(m, text, n.named_child(0)?, d);
            }
            "member_expression" => Expr::Field(
                self.expr(m, text, n.child_by_field_name("object")?, d)?,
                field(text, n, "property")?.into(),
            ),
            "subscript_expression" => Expr::Project(
                self.expr(m, text, n.child_by_field_name("object")?, d)?,
                "item".into(),
            ),
            "array" if n.named_child_count() <= 16 => Expr::Sequence(
                "Array".into(),
                children(n)
                    .map(|v| self.expr(m, text, v, d))
                    .collect::<Option<_>>()?,
            ),
            "call_expression" => {
                let fun = n.child_by_field_name("function")?;
                if react(&m.imports, raw(text, fun)) == Some("useMemo") {
                    return self.expr(m, text, body(arg(n)?)?, d);
                }
                let id = fun.child_by_field_name("property").unwrap_or(fun);
                let object = if let Some(obj) = fun.child_by_field_name("object") {
                    let value = self.expr(m, text, obj, d);
                    if value.is_none() && !m.imports.contains_key(raw(text, obj)) {
                        return None;
                    }
                    value
                } else {
                    None
                };
                Expr::Invoke {
                    site: codegraph_syntax::coordinates(text, id),
                    object,
                    args: vec![],
                    types: vec![],
                }
            }
            _ => return None,
        };
        self.facts.push(expr)
    }
}
pub struct ScriptRules<'a> {
    pub graph: &'a Graph,
    pub paths: &'a HashMap<PathBuf, usize>,
    pub names: &'a HashMap<String, Vec<Id>>,
}
impl Rules for ScriptRules<'_> {
    fn declaration(&self, ty: &Ty) -> Option<(usize, String)> {
        let m = &self.graph.files[ty.2];
        let (file, name) = if let Some((source, name)) = m.imports.get(&ty.0) {
            (self.graph.script_file(&m.path, source, self.paths)?, name)
        } else {
            (ty.2, &ty.0)
        };
        let dest = &self.graph.files[file];
        (!dest.incomplete && dest.facts.as_ref()?.fields.contains_key(name))
            .then(|| (file, name.clone()))
    }
    fn method(&self, ty: &Ty, name: &str) -> Option<Id> {
        let (file, class) = self.declaration(ty)?;
        single(
            self.names
                .get(name)?
                .iter()
                .copied()
                .filter(|&id| id.0 == file && self.graph.function(id).owner == class),
        )
    }
    fn deref<'a>(&self, t: &'a Ty) -> &'a Ty {
        t
    }
    fn project(&self, t: &Ty, _: &str) -> Option<Ty> {
        matches!(t.head(), "Array" | "ReadonlyArray" | "Set")
            .then(|| t.1.first().cloned())
            .flatten()
    }
    fn propagate(&self, t: &Ty) -> Option<Ty> {
        if t.head() == "Promise" {
            t.1.first().cloned()
        } else {
            Some(t.clone())
        }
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
pub trait ScriptLookup: Sized {
    fn script_file(
        &self,
        path: &Path,
        source: &str,
        paths: &HashMap<PathBuf, usize>,
    ) -> Option<usize>;
    fn imported<'a>(
        &'a self,
        file: usize,
        source: &'a str,
        name: &'a str,
        paths: &HashMap<PathBuf, usize>,
    ) -> Option<Id>;
    fn resolve_script(
        &self,
        from: Id,
        call: &Call,
        names: &HashMap<String, Vec<Id>>,
        paths: &HashMap<PathBuf, usize>,
    ) -> Option<Id>;
}
impl ScriptLookup for Graph {
    fn script_file(
        &self,
        path: &Path,
        source: &str,
        paths: &HashMap<PathBuf, usize>,
    ) -> Option<usize> {
        Some({
            let path = if !source.starts_with('.') {
                self.mapped(path, source)?
            } else {
                import_path(path, source)?
            };
            if let Some(&i) = paths.get(&path) {
                i
            } else {
                let stem = if path.extension().is_some_and(|v| v == "js") {
                    path.with_extension("")
                } else {
                    path
                };
                single(
                    ["ts", "tsx", "js", "jsx", "mts", "cts", "mjs", "cjs"]
                        .into_iter()
                        .flat_map(|ext| {
                            [
                                stem.with_added_extension(ext),
                                stem.join("index").with_extension(ext),
                            ]
                        })
                        .filter_map(|p| paths.get(&p).copied()),
                )?
            }
        })
    }
    // Only follow explicit renames. A cycle or a competing binding needs LSP.
    fn imported<'a>(
        &'a self,
        file: usize,
        source: &'a str,
        name: &'a str,
        paths: &Paths,
    ) -> Option<Id> {
        self.imported_by::<Script>(file, source, name, paths)
    }
    fn resolve_script(
        &self,
        from: Id,
        call: &Call,
        names: &HashMap<String, Vec<Id>>,
        paths: &HashMap<PathBuf, usize>,
    ) -> Option<Id> {
        let module = &self.files[from.0];
        let local = |id: Id| self.function(id);
        match &call.receiver {
            Receiver::Fixture(line, col) => module
                .functions
                .iter()
                .position(|f| (f.line, f.col) == (*line, *col))
                .map(|i| (from.0, i)),
            Receiver::Unknown | Receiver::Forwarded | Receiver::Inferred(..) => None,
            Receiver::Imported(src, name) => self.imported(from.0, src, name, paths),
            Receiver::Namespace(alias) => {
                let (src, key) = module.imports.get(alias)?;
                if key != "*" {
                    return None;
                }
                self.imported(from.0, src, &call.name, paths)
            }
            Receiver::TraitMethod(..) | Receiver::Typed(_) => None,
            Receiver::This | Receiver::Super | Receiver::Named(_) => {
                let mut owner = match &call.receiver {
                    Receiver::Named(s) => s,
                    Receiver::Super => module.bases.get(&local(from).owner)?,
                    _ => &local(from).owner,
                };
                let mut seen = std::collections::HashSet::new();
                while !owner.is_empty() && seen.insert(owner) {
                    let mut hits = names
                        .get(&call.name)?
                        .iter()
                        .copied()
                        .filter(|&id| id.0 == from.0 && local(id).owner == *owner);
                    if let Some(hit) = hits.next() {
                        return hits.next().is_none().then_some(hit);
                    }
                    owner = module.bases.get(owner)?;
                }
                None
            }
            Receiver::Local => self.local_binding::<Script>(from, call, names, paths),
        }
    }
}
struct Script;
impl codegraph_core::graph::bindings::Bindings for Script {
    fn accepts(p: &Path) -> bool {
        language(p) == Some("typescript")
    }
    fn source(graph: &Graph, file: usize, source: &str, paths: &Paths) -> Option<usize> {
        graph.script_file(&graph.files[file].path, source, paths)
    }
}

pub mod observe;

pub mod scan;

mod provider;
pub use provider::Provider;

pub mod endpoints;
