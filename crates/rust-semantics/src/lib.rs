use codegraph_api::{Receiver, single};
use codegraph_core::graph::*;
use codegraph_project::language;
use inference::Expr;
use package::CargoLookup;
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};

pub mod package;
mod qualified;
use codegraph_rust::rust_module;
pub trait RustLookup: Sized {
    fn resolve_rust(&self, from: Id, call: &Call, names: &Names, paths: &Paths) -> Option<Id>;
    fn rust_source(
        &self,
        file: usize,
        source: &str,
        paths: &HashMap<PathBuf, usize>,
    ) -> Option<usize>;
    fn rust_method(
        &self,
        file: usize,
        owner: &str,
        name: &str,
        paths: &HashMap<PathBuf, usize>,
    ) -> Option<Id>;
    fn rust_binding(
        &self,
        file: usize,
        qualifier: Option<&str>,
        name: &str,
        paths: &HashMap<PathBuf, usize>,
    ) -> Option<Id>;
    fn rust_type<'a>(
        &'a self,
        file: usize,
        name: &'a str,
        paths: &HashMap<PathBuf, usize>,
    ) -> Option<(usize, &'a str)>;
}
impl RustLookup for Graph {
    fn resolve_rust(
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
            Receiver::Imported(src, name) => self.imported_by::<Rust>(from.0, src, name, paths),
            Receiver::Namespace(alias) => {
                let (src, key) = module.imports.get(alias)?;
                if key != "*" {
                    return None;
                }
                self.imported_by::<Rust>(from.0, src, &call.name, paths)
            }
            Receiver::TraitMethod(owner, base) => {
                let id = self.rust_method(from.0, owner, &call.name, paths)?;
                let target = self.function(id);
                let expected = format!("{base}.{}", call.name);
                self.files[id.0]
                    .relations
                    .iter()
                    .any(|r| {
                        r.kind == "implements-method"
                            && (r.line, r.column) == (target.line, target.col)
                            && r.detail.rsplit("::").next() == Some(expected.as_str())
                    })
                    .then_some(id)
            }
            Receiver::This
                if let Some(id) =
                    self.rust_method(from.0, self.method_owner(from), &call.name, paths) =>
            {
                Some(id)
            }
            Receiver::Typed(owner) => self.rust_method(from.0, owner, &call.name, paths),
            Receiver::Named(source)
                if source.starts_with(char::is_uppercase)
                    && let Some(target) = self.rust_method(from.0, source, &call.name, paths) =>
            {
                Some(target)
            }
            Receiver::Named(source)
                if source
                    .rsplit_once("::")
                    .is_some_and(|(_, ty)| ty.starts_with(char::is_uppercase)) =>
            {
                self.rust_method(from.0, source, &call.name, paths)
            }
            Receiver::Named(source)
                if matches!(source.split("::").next(), Some("crate" | "self" | "super")) =>
            {
                self.imported_by::<Rust>(from.0, source, &call.name, paths)
            }
            Receiver::Named(source) if source.starts_with(char::is_lowercase) => {
                self.rust_binding(from.0, Some(source), &call.name, paths)
            }
            Receiver::This | Receiver::Super | Receiver::Named(_) => {
                let mut owner = match &call.receiver {
                    Receiver::Named(s) => s,
                    Receiver::Super => module.bases.get(&local(from).owner)?,
                    _ => &local(from).owner,
                };
                let mut seen = std::collections::HashSet::new();
                while !owner.is_empty() && seen.insert(owner) {
                    let origin = self.rust_type(from.0, owner, paths);
                    let mut hits = names.get(&call.name)?.iter().copied().filter(|&id| {
                        let candidate = &local(id).owner;
                        if candidate.is_empty() {
                            return false;
                        }
                        if id.0 == from.0 && candidate == owner && self.method_owner(id) == owner {
                            return true;
                        }
                        origin.is_some()
                            && language(&self.files[id.0].path) == Some("rust")
                            && self.rust_type(id.0, candidate, paths) == origin
                    });
                    if let Some(hit) = hits.next() {
                        return hits.next().is_none().then_some(hit);
                    }
                    owner = module.bases.get(owner)?;
                }
                None
            }
            Receiver::Local => {
                if !module.inline.is_empty()
                    && let Some(options) = names.get(&call.name)
                {
                    for namespace in module
                        .inline
                        .iter()
                        .rev()
                        .filter(|s| s.contains((call.line, call.col)))
                    {
                        let mut candidates = options
                            .iter()
                            .copied()
                            .filter(|&id| {
                                let f = local(id);
                                id.0 == from.0
                                    && f.parent.is_none()
                                    && f.owner.is_empty()
                                    && module
                                        .inline
                                        .iter()
                                        .rev()
                                        .find(|s| s.contains((f.line, f.col)))
                                        .is_some_and(|s| s.start == namespace.start)
                            })
                            .peekable();
                        if candidates.peek().is_some()
                            && !options
                                .iter()
                                .any(|&id| id.0 == from.0 && local(id).parent == Some(from.1))
                        {
                            return single(candidates);
                        }
                    }
                }
                self.local_binding::<Rust>(from, call, names, paths)
            }
        }
    }

    fn rust_source(
        &self,
        file: usize,
        source: &str,
        paths: &HashMap<PathBuf, usize>,
    ) -> Option<usize> {
        if self.modules.scope(file).is_some() {
            return self.scoped_module(file, source);
        }
        let module = &self.files[file];
        let head = source.split("::").next()?;
        if !matches!(head, "crate" | "super" | "self") {
            if let Some((src, key)) = module.imports.get(head) {
                return rust_module(
                    &module.path,
                    &format!("{src}::{key}{}", &source[head.len()..]),
                    paths,
                );
            }
            if module.globs == ["super::*"] && !module.children.iter().any(|s| s == head) {
                return self.rust_source(rust_module(&module.path, "super", paths)?, source, paths);
            }
        }
        if module.children.iter().any(|child| child == head) && !module.imports.contains_key(head) {
            rust_module(&module.path, &format!("self::{source}"), paths)
        } else {
            rust_module(&module.path, source, paths)
        }
    }
    fn rust_method(
        &self,
        file: usize,
        owner: &str,
        name: &str,
        paths: &HashMap<PathBuf, usize>,
    ) -> Option<Id> {
        let rules = RustRules { graph: self, paths };
        let ty = inference::expand_alias(self, &rules, Ty::named(owner).with_origin(file))?;
        rules.method(&ty, name)
    }

    fn rust_binding(
        &self,
        mut file: usize,
        qualifier: Option<&str>,
        name: &str,
        paths: &HashMap<PathBuf, usize>,
    ) -> Option<Id> {
        if self.modules.scope(file).is_some() {
            let target = match qualifier {
                Some(src) => self.scoped_module(file, src)?,
                None => file,
            };
            return match self.modules.value(target, name)? {
                modules::Symbol::Function(id) => Some(id),
                _ => None,
            };
        }
        let (head, suffix) = qualifier
            .map(|q| q.split_once("::").unwrap_or((q, "")))
            .unwrap_or((name, ""));
        loop {
            let module = &self.files[file];
            if module.incomplete {
                return None;
            }
            if let Some((src, key)) = module.imports.get(head) {
                if qualifier.is_none() {
                    return self.imported_by::<Rust>(file, src, key, paths);
                }
                let mut path = format!("{src}::{key}");
                if !suffix.is_empty() {
                    path.push_str("::");
                    path.push_str(suffix);
                }
                return self.imported_by::<Rust>(file, &path, name, paths);
            }
            if let Some(path) = qualifier
                && module.children.iter().any(|child| child == head)
            {
                return self.imported_by::<Rust>(file, &format!("self::{path}"), name, paths);
            }
            if module.globs.len() != 1 || module.globs[0] != "super::*" {
                return None;
            }
            let parent = rust_module(&module.path, "super", paths)?;
            let outer = &self.files[parent];
            if outer.incomplete {
                return None;
            }
            if qualifier.is_none()
                && outer
                    .functions
                    .iter()
                    .any(|f| f.name == name && f.owner.is_empty())
            {
                return self.imported_by::<Rust>(file, "super", name, paths);
            }
            file = parent;
        }
    }

    // Multiple impl blocks can share a type through an import or a parent
    // glob. Require both sides to reach the same declaration across files.
    fn rust_type<'a>(
        &'a self,
        mut file: usize,
        mut name: &'a str,
        paths: &HashMap<PathBuf, usize>,
    ) -> Option<(usize, &'a str)> {
        if self.modules.scope(file).is_some() {
            let (file, name) = match name.rsplit_once("::") {
                Some((path, name)) => (self.scoped_module(file, path)?, name),
                None => (file, name),
            };
            let symbol = self.modules.get(file, name)?;
            return match symbol {
                modules::Symbol::Type(i, j) => Some((i, &self.files[i].relations[j].symbol)),
                _ => None,
            };
        }
        let mut seen = std::collections::HashSet::new();
        while seen.insert((file, name)) {
            let module = &self.files[file];
            if module.incomplete {
                return None;
            }
            let mut declarations = module.relations.iter().filter(|r| {
                r.symbol == name && matches!(r.kind.as_str(), "struct" | "enum" | "trait")
            });
            if declarations.next().is_some() {
                return declarations.next().is_none().then_some((file, name));
            }
            if let Some((source, original)) = module.imports.get(name) {
                file = self.rust_source(file, source, paths)?;
                name = original;
            } else if module.globs.len() == 1 && module.globs[0] == "super::*" {
                file = rust_module(&module.path, "super", paths)?;
            } else {
                return None;
            }
        }
        None
    }
}

use inference::{Rules, Ty};

pub struct RustRules<'a> {
    pub graph: &'a Graph,
    pub paths: &'a HashMap<PathBuf, usize>,
}
impl RustRules<'_> {
    fn associated_result(&self, ty: &Ty, key: &str) -> Option<Ty> {
        let (file, owner) = self.declaration(ty)?;
        let id = self.graph.dispatch.get((file, &owner), key)?;
        let sig = self.graph.files[id.0].facts.as_ref()?.returns.get(&id.1)?;
        let env = sig
            .owner_generics
            .iter()
            .cloned()
            .zip(ty.1.iter().cloned())
            .collect();
        sig.output.instantiate(id.0, &env, &mut 64)
    }
    fn borrowed_item(&self, ty: &Ty) -> Option<(Ty, u8)> {
        self.iteration_item(ty, true)
    }
    fn iteration_item(&self, ty: &Ty, borrowed: bool) -> Option<(Ty, u8)> {
        let (file, owner) = self.declaration(ty)?;
        let id = self.graph.dispatch.get(
            (file, &owner),
            if borrowed {
                "#ref_iterator"
            } else {
                "#owned_iterator"
            },
        )?;
        let facts = self.graph.files[id.0].facts.as_ref()?;
        let (item, refs) = if borrowed {
            &facts.iterator_items
        } else {
            &facts.owned_items
        }
        .get(&id.1)?;
        let sig = facts.returns.get(&id.1)?;
        let receiver = sig.owner.as_ref()?;
        if receiver.1.len() != ty.1.len()
            || !receiver.1.iter().all(|p| sig.owner_generics.contains(&p.0))
        {
            return None;
        }
        let env = receiver
            .1
            .iter()
            .map(|p| p.0.clone())
            .zip(ty.1.iter().cloned())
            .collect();
        Some((item.instantiate(id.0, &env, &mut 64)?, *refs))
    }
    fn element_refs(&self, from: Id, key: inference::Key, depth: u8) -> u8 {
        if depth >= 12 {
            return 0;
        }
        let Some(facts) = self.graph.files[from.0].facts.as_ref() else {
            return 0;
        };
        if let Some(n) = facts.element_refs.get(&key) {
            return *n;
        }
        let expression = facts.expressions.get(key as usize);
        let (node, nested) = match expression {
            Some(Expr::Propagate(inner)) => (facts.expressions.get(*inner as usize), true),
            other => (other, false),
        };
        if let Some(Expr::Invoke { site, .. }) = node
            && let Some(id) = self
                .graph
                .function(from)
                .calls
                .iter()
                .find(|c| !c.callback && (c.line, c.col) == *site)
                .and_then(|c| c.to)
            && let Some(sig) = self.graph.files[id.0]
                .facts
                .as_ref()
                .and_then(|f| f.returns.get(&id.1))
        {
            return if nested {
                sig.nested_item_refs.unwrap_or(0)
            } else if matches!(sig.output.head(), "Vec" | "[]" | "VecDeque") {
                sig.item_refs
            } else {
                0
            };
        }
        match expression {
            Some(Expr::Borrow(inner, _) | Expr::Constrained(inner, ..)) => {
                self.element_refs(from, *inner, depth + 1)
            }
            Some(Expr::Field(base, field)) => {
                let mut node = facts.expressions.get(*base as usize);
                if let Some(Expr::Borrow(k, _)) = node {
                    node = facts.expressions.get(*k as usize);
                }
                let Some(Expr::Known(ty)) = node else {
                    return 0;
                };
                let owner = if ty.0 == "Self" {
                    self.graph.method_owner(from)
                } else {
                    &ty.0
                };
                self.graph
                    .rust_type(from.0, owner, self.paths)
                    .and_then(|(file, label)| {
                        self.graph.files[file]
                            .facts
                            .as_ref()?
                            .field_element_refs
                            .get(label)?
                            .get(field)
                    })
                    .copied()
                    .unwrap_or(0)
            }
            _ => 0,
        }
    }
    fn iterator_source(&self, from: Id, key: inference::Key) -> bool {
        let Some(facts) = self.graph.files[from.0].facts.as_ref() else {
            return false;
        };
        match facts.expressions.get(key as usize) {
            Some(Expr::Known(ty)) => ty.head() == "<iter>",
            Some(Expr::Invoke { site, .. }) => self
                .graph
                .function(from)
                .calls
                .iter()
                .find(|c| !c.callback && (c.line, c.col) == *site)
                .is_some_and(|c| {
                    if let Some(id) = c.to {
                        return self.graph.files[id.0]
                            .facts
                            .as_ref()
                            .and_then(|v| v.returns.get(&id.1))
                            .is_some_and(|s| s.output.head() == "<iter>");
                    }
                    matches!(
                        c.name.as_str(),
                        "iter"
                            | "iter_mut"
                            | "into_iter"
                            | "filter"
                            | "rev"
                            | "skip"
                            | "take"
                            | "peekable"
                            | "filter_map"
                            | "flat_map"
                    )
                }),
            _ => false,
        }
    }
    fn reference_depth(&self, from: Id, key: inference::Key, depth: u8) -> u8 {
        if depth >= 12 {
            return 0;
        }
        let Some(expr) = self.graph.files[from.0]
            .facts
            .as_ref()
            .and_then(|f| f.expressions.get(key as usize))
        else {
            return 0;
        };
        match expr {
            Expr::Constrained(inner, ..) => self.reference_depth(from, *inner, depth + 1),
            Expr::Borrow(inner, n) => {
                n.saturating_add(self.reference_depth(from, *inner, depth + 1))
            }
            Expr::Element(inner, ..) => u8::from(self.reference_depth(from, *inner, depth + 1) > 0),
            Expr::Project(inner, op) => match op.as_str() {
                "pattern_deref" => self
                    .reference_depth(from, *inner, depth + 1)
                    .saturating_sub(1),
                "slice_pattern" => {
                    self.reference_depth(from, *inner, depth + 1).min(1)
                        + self.element_refs(from, *inner, depth + 1)
                }
                "partition_point"
                | "sort_by_cached_key"
                | "sort_unstable_by_key"
                | "sort_by_key"
                | "sort_by"
                | "sort_unstable_by" => 1,
                "index" | "for" | "map" | "find" | "filter" | "take_while" | "skip_while"
                | "peeking_next" => {
                    if op == "for"
                        && let Some(facts) = self.graph.files[from.0].facts.as_ref()
                        && let Some(Expr::PatternField(_, field, owner)) =
                            facts.expressions.get(*inner as usize)
                        && self.reference_depth(from, *inner, depth + 1) > 0
                        && let Some((file, label)) = self.graph.rust_type(from.0, owner, self.paths)
                        && let Some((vars, fields)) = self.graph.files[file]
                            .facts
                            .as_ref()
                            .and_then(|f| f.fields.get(label))
                        && vars.is_empty()
                        && let Some(ty) = fields.get(field)
                        && let Some((_, refs)) = self.borrowed_item(&ty.clone().with_origin(file))
                    {
                        return refs;
                    }
                    if op == "for"
                        && let Some(facts) = self.graph.files[from.0].facts.as_ref()
                        && let Some(Expr::Borrow(key, _)) = facts.expressions.get(*inner as usize)
                        && let Some(Expr::Known(ty)) = facts.expressions.get(*key as usize)
                        && let Some((_, refs)) = self.borrowed_item(&ty.clone().with_origin(from.0))
                    {
                        return refs;
                    }
                    let source = self.reference_depth(from, *inner, depth + 1);
                    let item = self.element_refs(from, *inner, depth + 1);
                    if op == "index" {
                        return item;
                    }
                    // A function result already carries the declared item depth.
                    let returned = self.graph.files[from.0]
                        .facts
                        .as_ref()
                        .is_some_and(|facts| {
                            matches!(
                                facts.expressions.get(*inner as usize),
                                Some(Expr::Invoke { .. })
                            )
                        });
                    source
                        .saturating_add(if returned { 0 } else { item })
                        .saturating_add(u8::from(matches!(
                            op.as_str(),
                            "find" | "filter" | "take_while" | "skip_while" | "peeking_next"
                        )))
                }
                "is_none_or" | "is_some_and" | "any" | "all" | "flat_map" => {
                    self.reference_depth(from, *inner, depth + 1)
                }
                _ => 0,
            },
            Expr::Propagate(inner) => self.reference_depth(from, *inner, depth + 1),
            Expr::Invoke { site, object, .. } => {
                let Some(c) = self
                    .graph
                    .function(from)
                    .calls
                    .iter()
                    .find(|c| (c.line, c.col) == *site && !c.callback)
                else {
                    return 0;
                };
                if let Some(id) = c.to {
                    return self.graph.files[id.0]
                        .facts
                        .as_ref()
                        .and_then(|f| f.returns.get(&id.1))
                        .map_or(0, |sig| sig.item_refs);
                }
                let Some(k) = object else {
                    return 0;
                };
                match c.name.as_str() {
                    "last" if self.iterator_source(from, *k) => {
                        self.reference_depth(from, *k, depth + 1)
                    }
                    "next" | "next_back" => self
                        .reference_depth(from, *k, depth + 1)
                        .max(self.element_refs(from, *k, depth + 1)),
                    "iter" | "iter_mut" | "first" | "last" | "as_ref" | "as_slice" | "get" => {
                        1 + self.element_refs(from, *k, depth + 1)
                    }
                    "unwrap" | "expect" | "rev" | "skip" | "take" | "filter" | "peekable"
                    | "find" | "zip" => self.reference_depth(from, *k, depth + 1),
                    "peek" => self.reference_depth(from, *k, depth + 1).saturating_add(1),
                    _ => 0,
                }
            }
            Expr::PatternField(inner, field, _) => {
                let parent = self.graph.files[from.0]
                    .facts
                    .as_ref()
                    .and_then(|f| f.expressions.get(*inner as usize));
                let name = match parent {
                    Some(Expr::Borrow(k, _)) => self.graph.files[from.0]
                        .facts
                        .as_ref()
                        .and_then(|f| f.expressions.get(*k as usize)),
                    _ => parent,
                };
                let Some(Expr::Known(ty)) = name else {
                    return u8::from(self.reference_depth(from, *inner, depth + 1) > 0);
                };
                let owner = if ty.0 == "Self" {
                    self.graph.method_owner(from)
                } else {
                    &ty.0
                };
                let extra = self
                    .graph
                    .rust_type(from.0, owner, self.paths)
                    .and_then(|(file, label)| {
                        self.graph.files[file]
                            .facts
                            .as_ref()?
                            .borrowed_fields
                            .get(label)?
                            .get(field)
                    })
                    .copied()
                    .unwrap_or(0);
                extra + u8::from(self.reference_depth(from, *inner, depth + 1) > 0)
            }
            Expr::Variant(inner, base, case, field) => {
                let label = if base == "Self" {
                    self.graph.method_owner(from)
                } else {
                    base
                };
                let extra = self
                    .graph
                    .rust_type(from.0, label, self.paths)
                    .and_then(|(file, owner)| {
                        self.graph.files[file]
                            .facts
                            .as_ref()?
                            .variants
                            .get(owner)?
                            .borrowed
                            .get(case)?
                            .get(field)
                    })
                    .copied()
                    .unwrap_or(0);
                extra + u8::from(self.reference_depth(from, *inner, depth + 1) > 0)
            }
            _ => 0,
        }
    }
    fn view(&self, ty: &Ty) -> Option<Ty> {
        if matches!(
            ty.0.as_str(),
            "std::slice::Iter"
                | "std::slice::IterMut"
                | "core::slice::Iter"
                | "core::slice::IterMut"
                | "std::vec::IntoIter"
                | "std::array::IntoIter"
        ) {
            return Some(Ty("<iter>".into(), vec![ty.1.first()?.clone()], ty.2));
        }
        let (file, owner) = self.declaration(ty)?;
        if let Some(out) = self.associated_result(ty, "#iterator")
            && out.head() == "Option"
            && self.standard(&out)
        {
            return Some(Ty("<iter>".into(), vec![out.1.first()?.clone()], ty.2));
        }
        let facts = self.graph.files[file].facts.as_ref()?;
        let parent = facts.field_bases.get(&owner)?;
        let env = facts
            .fields
            .get(&owner)
            .into_iter()
            .flat_map(|(vars, _)| vars.iter().cloned())
            .zip(ty.1.iter().cloned())
            .collect();
        parent.instantiate(file, &env, &mut 64)
    }
    fn standard(&self, ty: &Ty) -> bool {
        if ty.0 == "anyhow::Result" && self.graph.scoped_module(ty.2, "anyhow").is_none() {
            return true;
        }
        if ty.0.contains("::") {
            return matches!(
                ty.0.split("::").next(),
                Some("std" | "core" | "alloc" | "tauri")
            );
        }
        let module = &self.graph.files[ty.2];
        if let Some((path, key)) = module.imports.get(&ty.0) {
            if path == "anyhow" && key == "Result" && ty.0 == "Result" {
                return true;
            }
            return key == &ty.0
                && matches!(
                    path.split("::").next(),
                    Some("std" | "core" | "alloc" | "tauri")
                );
        }
        !module.relations.iter().any(|r| {
            r.symbol == ty.0 && matches!(r.kind.as_str(), "struct" | "type" | "enum" | "trait")
        })
    }
}
impl Rules for RustRules<'_> {
    fn redirects(&self, call: &Call) -> bool {
        call.name == "to_string"
    }
    fn conversion(&self, call: &Call, source: &Ty, target: &Ty) -> Option<Id> {
        if integer(&target.0) && self.standard(target) {
            let (file, owner) = self.declaration(source)?;
            let method = if matches!(call.name.as_str(), "try_into" | "try_from") {
                "try_from"
            } else {
                "from"
            };
            return self
                .graph
                .dispatch
                .get((file, &owner), &format!("#convert:{method}:{}", target.0));
        }
        let (i, owner) = self.declaration(target)?;
        if call.name == "parse" {
            if !matches!(source.head(), "str" | "String") || !self.standard(source) {
                return None;
            }
            return self.graph.dispatch.get((i, &owner), "#parse");
        }
        if source.0 == "<integer>" {
            let key = if matches!(call.name.as_str(), "try_from" | "try_into") {
                "#try_integer"
            } else {
                "#integer"
            };
            return self.graph.dispatch.get((i, &owner), key);
        }
        let mut key = conversion_key(self, source)?;
        if matches!(call.name.as_str(), "try_from" | "try_into") {
            key.insert_str(0, "#try");
        }
        self.graph.dispatch.get((i, &owner), &key)
    }
    fn associated(&self, file: usize, owner: &str, name: &str) -> Option<Ty> {
        let ty = Ty::named(owner).with_origin(file);
        let (i, label) = self.declaration(&ty)?;
        let key = format!("{label}.{name}");
        self.graph.files[i]
            .relations
            .iter()
            .any(|r| {
                (r.kind == "associated-constant"
                    && r.symbol == key
                    && matches!(r.detail.split('<').next(),Some(t) if t=="Self"||t==label))
                    || (r.kind == "variant" && r.symbol == key)
            })
            .then_some(ty)
    }
    fn fill_defaults(&self, ty: &mut Ty, room: &mut usize) -> Option<()> {
        let Some((file, name)) = self.declaration(ty).or_else(|| self.alias_origin(ty)) else {
            return Some(());
        };
        let Some(params) = self.graph.files[file]
            .facts
            .as_ref()
            .and_then(|f| f.defaults.get(&name))
        else {
            return Some(());
        };
        if params.len() <= ty.1.len() {
            return Some(());
        }
        let mut env = HashMap::new();
        for (i, (key, default)) in params.iter().enumerate() {
            if i == ty.1.len() {
                let Some(value) = default else { break };
                ty.1.push(value.instantiate(file, &env, room)?);
            }
            env.insert(key.clone(), ty.1[i].clone());
        }
        Some(())
    }
    fn alias_origin(&self, ty: &Ty) -> Option<(usize, String)> {
        let (file, name) = match ty.0.rsplit_once("::") {
            Some((path, key)) => (self.graph.rust_source(ty.2, path, self.paths)?, key),
            None => (ty.2, ty.0.as_str()),
        };
        if self.graph.modules.scope(file).is_some() {
            let modules::Symbol::Alias(i, j) = self.graph.modules.get(file, name)? else {
                return None;
            };
            return Some((i, self.graph.files[i].relations[j].symbol.clone()));
        }
        let module = &self.graph.files[file];
        if let Some((path, key)) = module.imports.get(name) {
            return Some((self.graph.rust_source(file, path, self.paths)?, key.clone()));
        }
        module
            .facts
            .as_ref()?
            .aliases
            .contains_key(name)
            .then(|| (file, name.into()))
    }
    fn declaration(&self, ty: &Ty) -> Option<(usize, String)> {
        let (file, name) = match ty.0.rsplit_once("::") {
            Some((path, name)) => (self.graph.rust_source(ty.2, path, self.paths)?, name),
            None => (ty.2, ty.0.as_str()),
        };
        let (file, name) = self.graph.rust_type(file, name, self.paths)?;
        Some((file, name.to_owned()))
    }
    fn qualified(&self, from: Id, label: &str, call: &Call, argument: &Ty) -> Option<Id> {
        self.qualified_method(from, label, &call.name, argument)
    }
    fn overloads(&self, ty: &Ty, name: &str) -> &[Id] {
        let Some((file, owner)) = self.declaration(ty) else {
            return &[];
        };
        self.graph.dispatch.alternatives((file, &owner), name)
    }
    fn site_method(&self, from: Id, ty: &Ty, call: &Call) -> Option<Id> {
        if ty.2 == from.0
            && ty.1.is_empty()
            && let Some(id) = self
                .graph
                .dispatch
                .get((from.0, &format!("#local:{}:{}", from.1, ty.0)), &call.name)
        {
            return Some(id);
        }
        if call.name == "into_iter"
            && let Receiver::Inferred(key, _) = call.receiver
            && self.reference_depth(from, key, 0) > 0
            && let Some((file, label)) = self.declaration(ty)
            && let Some(target) = self.graph.dispatch.get((file, &label), "#ref_iterator")
        {
            return Some(target);
        }
        if ty.0 == "<iter>" {
            return self.graph.dispatch.get((from.0, "#<iter>"), &call.name);
        }
        let target = self.method(ty, &call.name).or_else(|| {
            // Resolve imported trait identities, including reexports through a prelude.
            single(
                self.overloads(ty, &call.name)
                    .iter()
                    .copied()
                    .filter(|&id| {
                        let f = self.graph.function(id);
                        let Some(r) = self.graph.files[id.0].relations.iter().find(|r| {
                            r.kind == "implements-method" && (r.line, r.column) == (f.line, f.col)
                        }) else {
                            return false;
                        };
                        let Some((path, _)) = r.detail.rsplit_once('.') else {
                            return false;
                        };
                        let label = path.split('<').next().unwrap_or_default();
                        let name = label.rsplit("::").next().unwrap_or_default();
                        self.graph
                            .rust_type(id.0, label, self.paths)
                            .is_some_and(|target| {
                                self.graph.rust_type(from.0, name, self.paths) == Some(target)
                            })
                    }),
            )
        })?;
        if let Receiver::Inferred(key, _) = call.receiver
            && self.graph.files[target.0]
                .facts
                .as_ref()?
                .returns
                .get(&target.1)
                .is_some_and(|s| s.by_value)
            && let Some((file, owner)) = self.declaration(ty)
            && let Some(id) = self
                .graph
                .dispatch
                .get((file, &owner), &format!("#borrowed:{}", call.name))
            && self
                .graph
                .rust_type(from.0, self.graph.method_owner(id), self.paths)
                == self
                    .graph
                    .rust_type(id.0, self.graph.method_owner(id), self.paths)
            && self.reference_depth(from, key, 0) > 0
        {
            return Some(id);
        }
        if let Receiver::Inferred(key, _) = call.receiver
            && let Some(facts) = self.graph.files[from.0].facts.as_ref()
            && let Some(
                Expr::Constrained(..)
                | Expr::Borrow(..)
                | Expr::Variant(..)
                | Expr::PatternField(..)
                | Expr::Project(..)
                | Expr::Propagate(..)
                | Expr::Invoke { .. },
            ) = facts.expressions.get(key as usize)
            && let Some((file, owner)) = self.declaration(ty)
            && let Some(reference) = self
                .graph
                .dispatch
                .get((file, &owner), &format!("#ref:{}", call.name))
            && self.reference_depth(from, key, 0) >= 2
            && self.graph.files[target.0].relations.iter().any(|r| {
                r.kind == "implements-method"
                    && (r.line, r.column)
                        == (
                            self.graph.function(target).line,
                            self.graph.function(target).col,
                        )
            })
        {
            return Some(reference);
        }
        Some(target)
    }
    fn method(&self, ty: &Ty, name: &str) -> Option<Id> {
        let ty = self.deref(ty);
        if matches!(ty.0.as_str(), "str" | "char" | "String") && self.standard(ty) {
            return self.graph.dispatch.get((ty.2, &format!("#{}", ty.0)), name);
        }
        let mut current = ty.clone();
        for _ in 0..8 {
            let (file, owner) = self.declaration(&current)?;
            if let Some(methods) = self.graph.dispatch.methods((file, &owner))
                && !current.1.is_empty()
                && let Some(Some(id)) = methods.get(&format!("#alias:{name}"))
                && let Some(expected) = inference::expand_alias(
                    self.graph,
                    self,
                    Ty::named(self.graph.method_owner(*id)).with_origin(id.0),
                )
                && self.compatible(&expected, &current)
            {
                return Some(*id);
            }
            if let Some(id) = self
                .graph
                .dispatch
                .methods((file, &owner))
                .and_then(|m| m.get(name))
            {
                let Some(target) = *id else {
                    let candidates = self.graph.dispatch.alternatives((file, &owner), name);
                    if candidates.is_empty() {
                        return None;
                    }
                    let mut concrete = None;
                    let mut inherent = None;
                    for &candidate in candidates {
                        let m = &self.graph.files[candidate.0];
                        let f = self.graph.function(candidate);
                        if let Some(pattern) = m.facts.as_ref()?.specializations.get(&candidate.1) {
                            if pattern.1.len() == current.1.len()
                                && pattern.1.iter().zip(&current.1).all(|(want, actual)| {
                                    want.instantiate(candidate.0, &HashMap::new(), &mut 64)
                                        .is_some_and(|t| self.compatible(&t, actual))
                                })
                                && concrete.replace(candidate).is_some()
                            {
                                return None;
                            }
                        } else if !m.relations.iter().any(|r| {
                            r.kind == "implements-method" && (r.line, r.column) == (f.line, f.col)
                        }) && inherent.replace(candidate).is_some()
                        {
                            return None;
                        }
                    }
                    return inherent.or(concrete);
                };
                if let Some(pattern) = self.graph.files[target.0]
                    .facts
                    .as_ref()?
                    .specializations
                    .get(&target.1)
                {
                    for (want, actual) in pattern.1.iter().zip(&current.1) {
                        if !actual.0.is_empty()
                            && !want.0.is_empty()
                            && !self.compatible(&want.clone().with_origin(target.0), actual)
                        {
                            return None;
                        }
                    }
                }
                return Some(target);
            }
            if name == "to_string"
                && let Some(id) = self.graph.dispatch.get((file, &owner), "#display")
            {
                return Some(id);
            }
            let facts = self.graph.files[file].facts.as_ref()?;
            let base = facts.field_bases.get(&owner)?;
            let env = facts
                .fields
                .get(&owner)
                .into_iter()
                .flat_map(|(vars, _)| vars.iter().cloned())
                .zip(current.1)
                .collect();
            current = base.instantiate(file, &env, &mut 64)?;
        }
        None
    }
    fn deref<'a>(&self, mut ty: &'a Ty) -> &'a Ty {
        while matches!(
            ty.head(),
            "Arc"
                | "Rc"
                | "Box"
                | "Cow"
                | "State"
                | "MutexGuard"
                | "RwLockReadGuard"
                | "RwLockWriteGuard"
        ) && self.standard(ty)
            && let Some(inner) = ty.1.first()
        {
            ty = inner;
        }
        ty
    }
    fn borrowed_projection(&self, ty: &Ty, operation: &str) -> Option<Ty> {
        if operation == "for"
            && let Some((item, _)) = self.borrowed_item(ty)
        {
            return Some(item);
        }
        self.project(ty, operation)
    }
    fn project(&self, ty: &Ty, operation: &str) -> Option<Ty> {
        if operation == "pattern_deref" {
            return Some(ty.clone());
        }
        if operation == "explicit_deref" {
            return Some(self.deref(ty).clone());
        }
        if operation == "closure_result" {
            return Some(Ty("<closure>".into(), vec![ty.clone()], ty.2));
        }
        if operation == "then" {
            return Some(Ty("std::option::Option".into(), vec![ty.clone()], ty.2));
        }
        let base = self.deref(ty);
        if operation == "for"
            && let Some((item, _)) = self.iteration_item(ty, false)
        {
            return Some(item);
        }
        if operation == "index"
            && let Some(output) = self.associated_result(base, "#index")
        {
            return Some(output);
        }
        let iter = self.view(base);
        let base = iter.as_ref().unwrap_or(base);
        if !self.standard(base) {
            return None;
        }
        match (base.head(), operation) {
            ("Option" | "Result", "map_or" | "map_or_else" | "map_or_default")
            | ("Vec" | "[]", "partition_point" | "sort_by" | "sort_unstable_by" | "dedup_by")
            | (
                "<iter>",
                "min_by" | "max_by" | "position" | "rposition" | "for_each" | "flat_map"
                | "max_by_key" | "min_by_key",
            ) => base.1.first().cloned(),
            ("bool", "not") => Some(base.clone()),
            ("Result", "error" | "map_err" | "is_err_and") => {
                if let Some(e) = base.1.get(1) {
                    return Some(e.clone());
                }
                let anyhow = base.0 == "anyhow::Result"
                    || base.0 == "Result"
                        && self.graph.files[base.2]
                            .imports
                            .get("Result")
                            .is_some_and(|(src, name)| src == "anyhow" && name == "Result");
                anyhow.then(|| Ty::named("anyhow::Error").with_origin(base.2))
            }
            ("BTreeMap" | "HashMap", "map_values") => Some(Ty(
                base.0.clone(),
                vec![Ty::default(), base.1.first()?.clone()],
                base.2,
            )),
            ("Vec" | "[]", "slice") => Some(Ty("[]".into(), vec![base.1.first()?.clone()], base.2)),
            ("Option", "optional_branch") => Some(ty.clone()),
            ("BTreeMap" | "HashMap", "for") if base.1.len() == 2 => {
                Some(Ty("()".into(), base.1.clone(), base.2))
            }
            ("BTreeMap" | "HashMap", "index") => base.1.get(1).cloned(),
            (
                "Vec" | "[]",
                "index"
                | "slice_pattern"
                | "sort_by_cached_key"
                | "sort_unstable_by_key"
                | "sort_by_key",
            )
            | (
                "Vec" | "[]" | "<iter>" | "<into_iter>" | "Option" | "Result" | "HashSet"
                | "BTreeSet" | "VecDeque",
                "for",
            )
            | ("Option" | "Result" | "<iter>", "map" | "filter")
            | ("Option", "is_some_and" | "is_none_or" | "and_then")
            | ("Result", "is_ok_and" | "and_then")
            | (
                "<iter>",
                "peeking_next"
                | "find"
                | "inspect"
                | "take_while"
                | "skip_while"
                | "filter_map"
                | "any"
                | "all"
                | "find_map"
                | "sort_by_cached_key"
                | "sort_unstable_by_key"
                | "sort_by_key",
            ) => base.1.first().cloned(),
            _ => None,
        }
    }
    fn propagate(&self, ty: &Ty) -> Option<Ty> {
        (matches!(ty.head(), "Result" | "Option") && self.standard(ty))
            .then(|| ty.1.first().cloned())
            .flatten()
    }
    fn compatible(&self, left: &Ty, right: &Ty) -> bool {
        if left == right {
            return true;
        }
        if left.1.len() != right.1.len() {
            return false;
        }
        let same = match self.declaration(left) {
            Some(origin) => self.declaration(right) == Some(origin),
            None => {
                left.head() == right.head()
                    && matches!(left.head(), "Option" | "Result" | "Vec" | "()")
                    && self.standard(left)
                    && self.standard(right)
            }
        };
        same && left
            .1
            .iter()
            .zip(&right.1)
            .all(|(a, b)| self.compatible(a, b))
    }
    fn expected_argument(&self, receiver: &Ty, name: &str, pos: usize) -> Option<Ty> {
        let ty = self.deref(receiver);
        if !self.standard(ty) {
            return None;
        }
        match (ty.head(), name, pos) {
            ("Vec", "push", 0)
            | ("Vec", "insert", 1)
            | ("VecDeque", "push_front" | "push_back", 0)
            | ("BTreeSet" | "HashSet", "insert", 0)
            | ("Option", "insert" | "get_or_insert" | "unwrap_or", 0)
            | ("Result", "unwrap_or", 0) => ty.1.first().cloned(),
            ("HashMap" | "BTreeMap", "insert", 0 | 1) => ty.1.get(pos).cloned(),
            _ => None,
        }
    }
    fn uses_argument(&self, method: &str) -> bool {
        matches!(
            method,
            "and_then"
                | "find_map"
                | "filter_map"
                | "map"
                | "zip"
                | "then"
                | "flat_map"
                | "map_err"
        )
    }
    fn intrinsic(
        &self,
        file: usize,
        call: &Call,
        object: Option<&Ty>,
        argument: Option<Ty>,
        types: &[Ty],
    ) -> Option<Ty> {
        let name = call.name.as_str();
        if name == "downcast_ref"
            && let [ty] = types
            && ty.1.is_empty()
            && object.is_some_and(|o| self.standard(o) || o.0 == "anyhow::Error")
        {
            return Some(Ty(
                "std::option::Option".into(),
                vec![ty.clone().with_origin(file)],
                file,
            ));
        }
        let Some(obj) = object else {
            if let Receiver::Named(owner) = &call.receiver {
                if name.starts_with(char::is_uppercase)
                    && let Some(ty) = self.associated(file, owner, name)
                {
                    return Some(ty);
                }
                if owner == "serde_json"
                    && matches!(
                        name,
                        "from_reader" | "from_slice" | "from_str" | "from_value"
                    )
                    && self.graph.scoped_module(file, owner).is_none()
                    && let Some(result) = types.last()
                {
                    return Some(Ty(
                        "std::result::Result".into(),
                        vec![result.instantiate(file, &HashMap::new(), &mut 64)?],
                        file,
                    ));
                }
                if matches!(
                    name,
                    "from_arg_matches" | "from_arg_matches_mut" | "try_parse_from" | "try_parse"
                ) {
                    let ty = Ty::named(owner).with_origin(file);
                    let (i, label) = self.declaration(&ty)?;
                    let module = &self.graph.files[i];
                    if module.facts.as_ref()?.parsers.contains(&label)
                        && module.imports.values().any(|(src, _)| src == "clap")
                    {
                        return Some(Ty("std::result::Result".into(), vec![ty], file));
                    }
                }
            }
            if let (Receiver::Named(owner), "default" | "from") = (&call.receiver, name) {
                let ty = Ty::named(owner).with_origin(file);
                self.declaration(&ty)?;
                return Some(ty);
            }
            if call.receiver == Receiver::Local && name.starts_with(char::is_uppercase) {
                let ty = Ty::named(name).with_origin(file);
                if let Some((i, label)) = self.declaration(&ty)
                    && self.graph.files[i]
                        .facts
                        .as_ref()?
                        .constructors
                        .contains(&label)
                {
                    return Some(ty);
                }
            }
            let wrapper = match (&call.receiver, name) {
                (Receiver::Named(owner), "new")
                    if matches!(
                        owner.rsplit("::").next()?,
                        "Box" | "Arc" | "Rc" | "Mutex" | "RwLock"
                    ) =>
                {
                    owner.as_str()
                }
                (Receiver::Local, "Some") => "Option",
                (Receiver::Local, "Ok") => "Result",
                _ => return None,
            };
            let ty = Ty(wrapper.into(), vec![argument?], file);
            return self.standard(&ty).then_some(ty);
        };
        if name == "as_ref" && matches!(obj.head(), "Option" | "Result") && self.standard(obj) {
            return Some(obj.clone());
        }
        if name == "clone" {
            return Some(obj.clone());
        }
        if self.standard(obj) {
            match (obj.head(), name) {
                ("Option" | "Result", "iter" | "iter_mut") | ("Result", "into_iter") => {
                    return Some(Ty("<iter>".into(), vec![obj.1.first()?.clone()], file));
                }
                ("String" | "str", "chars") => {
                    return Some(Ty(
                        "<iter>".into(),
                        vec![Ty::named("char").with_origin(file)],
                        file,
                    ));
                }
                (
                    "String" | "str",
                    "lines" | "split_whitespace" | "split" | "rsplit" | "split_terminator",
                ) => {
                    return Some(Ty(
                        "<iter>".into(),
                        vec![Ty::named("str").with_origin(file)],
                        file,
                    ));
                }
                ("String", "as_str")
                | (
                    "String" | "str",
                    "trim" | "trim_end" | "trim_start" | "trim_matches" | "trim_start_matches"
                    | "trim_end_matches",
                ) => return Some(Ty::named("str").with_origin(file)),
                ("String" | "str", "strip_suffix" | "strip_prefix") => {
                    return Some(Ty(
                        "std::option::Option".into(),
                        vec![Ty::named("str").with_origin(file)],
                        file,
                    ));
                }
                ("Cow", "into_owned" | "to_mut") if obj.1.first()?.head() == "str" => {
                    return Some(Ty::named("String").with_origin(file));
                }
                ("Box" | "Rc" | "Arc" | "Cow", "as_ref" | "deref")
                | ("Box", "as_mut" | "deref_mut")
                | ("RefCell", "borrow" | "borrow_mut" | "into_inner" | "get_mut") => {
                    return obj.1.first().cloned();
                }
                ("HashMap" | "BTreeMap", "keys" | "values" | "values_mut") => {
                    return Some(Ty(
                        "<iter>".into(),
                        vec![obj.1.get(usize::from(name != "keys"))?.clone()],
                        file,
                    ));
                }
                ("HashMap" | "BTreeMap", "iter" | "iter_mut" | "into_iter") if obj.1.len() >= 2 => {
                    return Some(Ty(
                        "<iter>".into(),
                        vec![Ty("()".into(), obj.1[..2].to_vec(), file)],
                        file,
                    ));
                }
                ("Vec", "as_slice" | "as_mut_slice") => {
                    return Some(Ty("[]".into(), vec![obj.1.first()?.clone()], file));
                }
                ("<iter>", "flatten") => {
                    return Some(Ty(
                        "<iter>".into(),
                        vec![self.project(obj.1.first()?, "for")?],
                        file,
                    ));
                }
                _ => {}
            }
        }
        let base = self.deref(obj);
        let iter = self.view(base);
        let base = iter.as_ref().unwrap_or(base);
        if !self.standard(base) {
            return None;
        }
        match (base.head(), name) {
            ("Vec" | "[]", "split_first" | "split_first_mut" | "split_last" | "split_last_mut") => {
                let elt = base.1.first()?.clone();
                let pair = Ty(
                    "()".into(),
                    vec![elt.clone(), Ty("[]".into(), vec![elt], file)],
                    file,
                );
                Some(Ty("std::option::Option".into(), vec![pair], file))
            }
            ("Vec" | "[]", "windows" | "chunks" | "chunks_mut" | "chunks_exact" | "rchunks") => {
                Some(Ty(
                    "<iter>".into(),
                    vec![Ty("[]".into(), vec![base.1.first()?.clone()], file)],
                    file,
                ))
            }
            ("bool", "then") => Some(Ty("std::option::Option".into(), vec![argument?], file)),
            ("Option", "flatten")
                if base.1.first()?.head() == "Option" && self.standard(base.1.first()?) =>
            {
                base.1.first().cloned()
            }
            ("Result", "transpose") if base.1.first()?.head() == "Option" => {
                let mut args = vec![self.propagate(base.1.first()?)?];
                args.extend(base.1.get(1).cloned());
                Some(Ty(
                    "std::option::Option".into(),
                    vec![Ty("std::result::Result".into(), args, file)],
                    file,
                ))
            }
            ("Option", "transpose") if base.1.first()?.head() == "Result" => {
                let inner = self.propagate(base.1.first()?)?;
                Some(Ty(
                    "std::result::Result".into(),
                    vec![Ty("std::option::Option".into(), vec![inner], file)],
                    file,
                ))
            }
            ("Result", "err") => Some(Ty(
                "std::option::Option".into(),
                vec![base.1.get(1)?.clone()],
                file,
            )),
            ("Option" | "Result" | "<iter>", "map") => {
                let mut output = base.clone();
                *output.1.first_mut()? = argument?;
                Some(output)
            }
            ("<iter>", "flat_map") => Some(Ty(
                "<iter>".into(),
                vec![self.project(&argument?, "for")?],
                file,
            )),
            ("<iter>", "filter_map") => {
                let result = argument?;
                (result.head() == "Option" && self.standard(&result))
                    .then(|| Ty("<iter>".into(), result.1, file))
            }
            ("<into_iter>" | "Option", "into_iter") => {
                Some(Ty("<iter>".into(), vec![base.1.first()?.clone()], file))
            }
            ("Option", "zip") => {
                let rhs = argument?;
                if rhs.head() != "Option" || !self.standard(&rhs) {
                    return None;
                }
                Some(Ty(
                    "std::option::Option".into(),
                    vec![Ty(
                        "()".into(),
                        vec![self.propagate(base)?, self.propagate(&rhs)?],
                        file,
                    )],
                    file,
                ))
            }
            ("Option", "get_or_insert" | "get_or_insert_with" | "insert") => self.propagate(base),
            ("<iter>", "zip") => {
                let rhs = argument?;
                let other = self.project(&rhs, "for")?;
                Some(Ty(
                    "<iter>".into(),
                    vec![Ty("()".into(), vec![base.1.first()?.clone(), other], file)],
                    file,
                ))
            }
            ("HashMap" | "BTreeMap", "get" | "get_mut") => Some(Ty(
                "std::option::Option".into(),
                vec![base.1.get(1)?.clone()],
                file,
            )),
            ("Option" | "Result", "and_then") | ("<iter>", "find_map") => {
                let result = argument?;
                let expected = if name == "find_map" {
                    "Option"
                } else {
                    base.head()
                };
                (result.head() == expected && self.standard(&result)).then_some(result)
            }
            ("<iter>", "collect") if types.is_empty() || types.first()?.head() == "Vec" => {
                Some(Ty("[]".into(), vec![base.1.first()?.clone()], file))
            }
            ("<iter>", "enumerate") => Some(Ty(
                "<iter>".into(),
                vec![Ty(
                    "()".into(),
                    vec![
                        Ty::named("usize").with_origin(file),
                        base.1.first()?.clone(),
                    ],
                    file,
                )],
                file,
            )),
            ("<iter>", "cloned" | "copied") => Some(base.clone()),
            ("Option", "or" | "or_else" | "inspect" | "copied" | "cloned")
            | ("Result", "inspect" | "inspect_err" | "with_context" | "context") => {
                Some(base.clone())
            }
            ("Option", "take" | "as_deref" | "as_deref_mut") => Some(base.clone()),
            (
                "Vec" | "[]" | "VecDeque" | "HashSet" | "BTreeSet",
                "iter" | "iter_mut" | "into_iter",
            ) => Some(Ty("<iter>".into(), vec![base.1.first()?.clone()], file)),
            (
                "<iter>",
                "rev" | "filter" | "into_iter" | "skip" | "take" | "step_by" | "inspect" | "fuse"
                | "peekable" | "by_ref" | "chain" | "take_while" | "skip_while",
            ) => Some(base.clone()),
            (
                "<iter>",
                "peeking_next" | "find" | "next" | "peek" | "last" | "next_back" | "min_by_key"
                | "max_by_key" | "min_by" | "max_by" | "nth_back" | "nth" | "min" | "max",
            )
            | (
                "VecDeque",
                "front" | "front_mut" | "back" | "back_mut" | "pop_front" | "pop_back",
            )
            | ("Vec", "pop")
            | ("Vec" | "[]", "first_mut" | "last_mut")
            | ("Result", "ok")
            | ("Option", "filter") => Some(Ty(
                "std::option::Option".into(),
                vec![base.1.first()?.clone()],
                file,
            )),
            ("Option", "ok_or" | "ok_or_else") => Some(Ty(
                "std::result::Result".into(),
                vec![base.1.first()?.clone()],
                file,
            )),
            (
                "Result" | "Option",
                "unwrap" | "expect" | "unwrap_or" | "unwrap_or_default" | "unwrap_or_else",
            ) => self.propagate(base),
            ("Result", "map_err") => {
                let mut args = vec![base.1.first()?.clone()];
                args.extend(argument);
                Some(Ty(base.0.clone(), args, base.2))
            }
            ("Mutex", "lock") | ("RwLock", "read" | "write") => {
                let guard = match name {
                    "lock" => "MutexGuard",
                    "read" => "RwLockReadGuard",
                    _ => "RwLockWriteGuard",
                };
                Some(Ty(
                    "std::result::Result".into(),
                    vec![Ty(
                        format!("std::sync::{guard}"),
                        vec![base.1.first()?.clone()],
                        file,
                    )],
                    file,
                ))
            }
            ("Option", "as_ref" | "as_mut") => Some(base.clone()),
            ("Vec" | "[]", "first" | "last" | "get" | "get_mut") => Some(Ty(
                "std::option::Option".into(),
                vec![base.1.first()?.clone()],
                file,
            )),
            _ => None,
        }
    }
}

fn integer(name: &str) -> bool {
    matches!(
        name,
        "usize"
            | "isize"
            | "u128"
            | "i128"
            | "u64"
            | "i64"
            | "u32"
            | "i32"
            | "u16"
            | "i16"
            | "u8"
            | "i8"
    )
}

fn conversion_key(rules: &RustRules, ty: &Ty) -> Option<String> {
    if !ty.1.is_empty() {
        let args =
            ty.1.iter()
                .map(|arg| conversion_key(rules, arg))
                .collect::<Option<Vec<_>>>()?;
        if matches!(
            ty.head(),
            "Box" | "Rc" | "Arc" | "Vec" | "Option" | "Result" | "[]" | "()"
        ) && rules.standard(ty)
        {
            return Some(format!("#builtin:{}<{}>", ty.head(), args.join(",")));
        }
        let (i, key) = rules.declaration(ty)?;
        return Some(format!("#from:{i}:{key}<{}>", args.join(",")));
    }
    if integer(&ty.0) || matches!(ty.0.as_str(), "char" | "str" | "bool") {
        return Some(format!("#from:{}", ty.0));
    }
    let (i, key) = rules.declaration(ty)?;
    Some(format!("#from:{i}:{key}"))
}
fn local_path(m: &Module, at: (usize, usize), label: &str) -> String {
    if label.contains("::") {
        return label.to_owned();
    }
    let mut path = String::new();
    for scope in m.inline.iter().filter(|s| s.contains(at)) {
        path.push_str(&scope.name);
        path.push_str("::");
    }
    path.push_str(label);
    path
}

pub fn dispatch(g: &Graph, paths: &HashMap<PathBuf, usize>) -> dispatch::Dispatch {
    let mut direct = dispatch::Dispatch::default();
    let mut extensions = dispatch::Dispatch::default();
    let mut references = dispatch::Dispatch::default();
    for (id, f) in g.definitions() {
        if language(&g.files[id.0].path) != Some("rust") {
            continue;
        }
        if let Some(facts) = &g.files[id.0].facts
            && let Some(sig) = facts.returns.get(&id.1)
            && let Some(owner) = &sig.owner
        {
            if let Some(parent) = f.parent
                && owner.1.is_empty()
            {
                direct.add((id.0, &format!("#local:{parent}:{}", owner.0)), &f.name, id);
            }
            if integer(&owner.0)
                && let Some(input) = facts.conversion_inputs.get(&id.1)
                && input.1.is_empty()
                && let Some(origin) = g.rust_type(id.0, &input.0, paths)
            {
                direct.add(origin, &format!("#convert:{}:{}", f.name, owner.0), id);
            }
        }
        if g.files[id.0]
            .facts
            .as_ref()
            .and_then(|v| v.returns.get(&id.1))
            .is_some_and(|s| s.item_parameter.is_some())
            && let Some(contract) = g.files[id.0]
                .relations
                .iter()
                .find(|r| r.kind == "implements-method" && (r.line, r.column) == (f.line, f.col))
            && let Some((path, _)) = contract.detail.rsplit_once('.')
            && let Some(origin) = g.rust_type(id.0, path.split('<').next().unwrap_or(path), paths)
        {
            extensions.add(origin, &format!("<iter>:{}", f.name), id);
            direct.add((origin.0, "#<iter>"), &f.name, id);
        }
        if let Some(contract) = g.files[id.0]
            .facts
            .as_ref()
            .and_then(|facts| facts.reference_impls.get(&id.1))
            && let Some(origin) = g.rust_type(id.0, contract, paths)
        {
            references.add(origin, &f.name, id);
        }
        if let Some(facts) = &g.files[id.0].facts
            && (facts.iterator_items.contains_key(&id.1) || facts.owned_items.contains_key(&id.1))
            && let Some(ty) = facts.returns.get(&id.1).and_then(|s| s.owner.as_ref())
            && let Some(origin) = g.rust_type(id.0, &ty.0, paths)
        {
            direct.add(
                origin,
                if facts.iterator_items.contains_key(&id.1) {
                    "#ref_iterator"
                } else {
                    "#owned_iterator"
                },
                id,
            );
        }
        if !f.owner.is_empty()
            && g.files[id.0]
                .facts
                .as_ref()
                .is_some_and(|v| v.aliases.contains_key(g.method_owner(id)))
        {
            let rules = RustRules { graph: g, paths };
            if let Some(expanded) =
                inference::expand_alias(g, &rules, Ty::named(g.method_owner(id)).with_origin(id.0))
                && let Some((file, label)) = rules.declaration(&expanded)
            {
                direct.add((file, &label), &format!("#alias:{}", f.name), id);
            }
        }
        let primitive = f
            .owner
            .trim_start_matches('&')
            .split_whitespace()
            .last()
            .unwrap_or_default();
        if matches!(primitive, "str" | "char" | "String")
            && (primitive != "String" || g.rust_type(id.0, primitive, paths).is_none())
            && let Some(contract) = g.files[id.0]
                .relations
                .iter()
                .find(|r| r.kind == "implements-method" && (r.line, r.column) == (f.line, f.col))
            && let Some((path, _)) = contract.detail.rsplit_once('.')
            && let label = local_path(&g.files[id.0], (f.line, f.col), path)
            && let Some(origin) = g.rust_type(id.0, &label, paths)
        {
            extensions.add(origin, &format!("{primitive}:{}", f.name), id);
        }
        if !f.owner.is_empty()
            && let Some(origin) = g.rust_type(
                id.0,
                g.files[id.0]
                    .facts
                    .as_ref()
                    .and_then(|facts| facts.specializations.get(&id.1))
                    .map_or_else(|| g.method_owner(id), |ty| ty.0.as_str()),
                paths,
            )
        {
            direct.add(origin, &f.name, id);
            if matches!(f.name.as_str(), "index" | "from_str")
                && let Some(contract) = g.files[id.0].relations.iter().find(|r| {
                    r.kind == "implements-method" && (r.line, r.column) == (f.line, f.col)
                })
                && let Some((path, _)) = contract.detail.rsplit_once('.')
            {
                match path.split('<').next() {
                    Some("std::ops::Index" | "core::ops::Index" | "Index") => {
                        direct.add(origin, "#index", id)
                    }
                    Some("std::str::FromStr" | "core::str::FromStr" | "FromStr") => {
                        direct.add(origin, "#parse", id)
                    }
                    _ => {}
                }
            }
            if f.name == "next"
                && g.files[id.0].relations.iter().any(|r| {
                    r.kind == "implements-method"
                        && (r.line, r.column) == (f.line, f.col)
                        && matches!(
                            r.detail.as_str(),
                            "Iterator.next"
                                | "std::iter::Iterator.next"
                                | "core::iter::Iterator.next"
                        )
                })
            {
                direct.add(origin, "#iterator", id);
            }
            if f.name == "fmt"
                && g.files[id.0].relations.iter().any(|r| {
                    r.kind == "implements-method"
                        && (r.line, r.column) == (f.line, f.col)
                        && matches!(
                            r.detail.as_str(),
                            "Display.fmt"
                                | "std::fmt::Display.fmt"
                                | "core::fmt::Display.fmt"
                                | "fmt::Display.fmt"
                        )
                })
            {
                direct.add(origin, "#display", id);
            }
            if let Some(source) = g.files[id.0]
                .facts
                .as_ref()
                .and_then(|facts| facts.conversion_inputs.get(&id.1))
                && let Some(key) = conversion_key(
                    &RustRules { graph: g, paths },
                    &source
                        .instantiate(id.0, &HashMap::new(), &mut 64)
                        .unwrap_or_default(),
                )
            {
                if integer(&source.0) {
                    direct.add(
                        origin,
                        if f.name == "try_from" {
                            "#try_integer"
                        } else {
                            "#integer"
                        },
                        id,
                    );
                }
                if f.name == "try_from" {
                    direct.add(origin, &format!("#try{key}"), id);
                } else {
                    direct.add(origin, &key, id);
                }
            }
        }
    }
    let mut implications = HashMap::<_, Vec<_>>::new();
    for (i, m) in g.files.iter().enumerate() {
        if let Some(facts) = &m.facts {
            for (bound, contract) in &facts.implications {
                if let (Some(a), Some(b)) = (
                    g.rust_type(i, bound, paths),
                    g.rust_type(i, contract, paths),
                ) {
                    implications.entry(a).or_default().push(b);
                }
            }
        }
    }
    let mut defaults = dispatch::Dispatch::default();
    for (i, m) in g
        .files
        .iter()
        .enumerate()
        .filter(|(_, m)| language(&m.path) == Some("rust"))
    {
        for alias in m.imports.keys() {
            if let Some(origin) = g.rust_type(i, alias, paths)
                && let Some(methods) = extensions.methods(origin)
            {
                for (name, &id) in methods {
                    if let Some(id) = id
                        && let Some((primitive, method)) = name.split_once(':')
                    {
                        direct.add((i, &format!("#{primitive}")), method, id)
                    }
                }
            }
        }
        for r in m.relations.iter().filter(|r| r.kind == "implements") {
            let base = |s: &str| s.split('<').next().unwrap_or_default().trim().to_owned();
            let owner = local_path(m, (r.line, r.column), &base(&r.symbol));
            let contract = local_path(m, (r.line, r.column), &base(&r.detail));
            let Some(origin) = g.rust_type(i, &owner, paths) else {
                continue;
            };
            let Some(trait_id) = g.rust_type(i, &contract, paths) else {
                continue;
            };
            if let Some(methods) = references.methods(trait_id) {
                for (name, &target) in methods {
                    if let Some(id) = target {
                        direct.add(origin, &format!("#ref:{name}"), id);
                    }
                }
            }
            let mut todo = vec![trait_id];
            let mut seen = std::collections::HashSet::new();
            while let Some(contract) = todo.pop() {
                if !seen.insert(contract) {
                    continue;
                }
                if let Some(edges) = implications.get(&contract) {
                    todo.extend(edges.iter().copied());
                }
                if let Some(methods) = direct.methods(contract) {
                    for (name, &target) in methods {
                        if let Some(id) = target {
                            defaults.add(origin, name, id);
                            if let Some(own) = direct.get(origin, name)
                                && g.files[own.0]
                                    .facts
                                    .as_ref()
                                    .and_then(|v| v.returns.get(&own.1))
                                    .is_some_and(|sig| sig.by_value)
                                && g.files[id.0]
                                    .facts
                                    .as_ref()
                                    .and_then(|v| v.returns.get(&id.1))
                                    .is_some_and(|sig| !sig.by_value)
                            {
                                defaults.add(origin, &format!("#borrowed:{name}"), id);
                            }
                        }
                    }
                }
            }
        }
    }
    direct.inherit(defaults);
    direct
}
pub use codegraph_rust::rust_file_module;
struct Rust;
impl bindings::Bindings for Rust {
    const INLINE: bool = true;
    fn accepts(path: &Path) -> bool {
        language(path) == Some("rust")
    }
    fn source(g: &Graph, file: usize, src: &str, paths: &Paths) -> Option<usize> {
        g.rust_source(file, src, paths)
    }
    fn select(g: &Graph, ids: impl Iterator<Item = Id>) -> Option<Id> {
        g.active_rust_definition(ids)
    }
    fn fallback(g: &Graph, file: usize, name: &str, paths: &Paths) -> Option<Id> {
        g.rust_binding(file, None, name, paths)
    }
}

pub mod lower;

pub mod observe;

pub mod scan;

mod provider;
pub use provider::Provider;

/// Only a single trait declaration can stand in for a missing body.
pub fn contract(g: &Graph, target: &str) -> Option<(PathBuf, usize, usize)> {
    let mut hits = g.files.iter().flat_map(|m| {
        m.relations
            .iter()
            .filter(|r| r.kind == "trait-method" && r.symbol == target)
            .map(|r| (m.path.clone(), r.line, r.column))
    });
    let first = hits.next()?;
    hits.next().is_none().then_some(first)
}
pub fn dispatch_kind(kind: &str) -> Option<bool> {
    match kind {
        "match" => Some(true),
        "arm-call" => Some(false),
        _ => None,
    }
}
pub fn ambiguous(
    g: &Graph,
    base: &Path,
    root: &Path,
    tests: bool,
    matches: impl Fn(&Path, &Function) -> bool,
) -> bool {
    g.definitions()
        .filter(|(id, f)| {
            let m = &g.files[id.0];
            !m.incomplete
                && (tests || !f.test)
                && language(&m.path) == Some("rust")
                && matches(&m.path, f)
                && base.join(&m.path).starts_with(root)
        })
        .take(2)
        .count()
        > 1
}

pub mod endpoints;
