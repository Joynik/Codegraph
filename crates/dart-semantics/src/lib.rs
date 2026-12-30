//! Dart syntax facts. Only link receivers supported by local type or import evidence.
mod callbacks;
pub mod external;
pub mod flow;
mod libraries;
mod members;
mod promotions;
use codegraph_api::{Frontend, Receiver, single};
use codegraph_core::graph::*;
use codegraph_project::language;
use codegraph_syntax::coordinates;
use codegraph_syntax::{ancestors, field, raw, walk};
use std::{
    collections::{BTreeMap, HashMap},
    path::PathBuf,
};
use tree_sitter::Node;

// Keep each directive independently, including aliases of the same URI.
use codegraph_dart_syntax::{
    children, initializer, is_type, route, signature, super_constructor, target,
};
pub use codegraph_model::dart::Import;
fn relation(m: &mut Module, text: &str, n: Node, kind: &str, symbol: &str, detail: &str) {
    let (line, column) = coordinates(text, n);
    m.relations.push(Relation {
        kind: kind.into(),
        symbol: symbol.into(),
        detail: detail.into(),
        line,
        column,
    });
}
fn call_site<'tree, 'src>(
    text: &'src str,
    n: Node<'tree>,
) -> Option<(Node<'tree>, &'src str, Receiver, bool)> {
    if let Some((site, class, prefix)) = codegraph_dart_syntax::unnamed_reference(n) {
        let name = raw(text, class);
        let owner = prefix.map_or_else(|| name.to_owned(), |p| format!("{}.{name}", raw(text, p)));
        return Some((site, name, Receiver::Named(owner), true));
    }
    if let Some((site, named)) = codegraph_dart_syntax::redirect(n) {
        let class = field(text, ancestors(n).find(|a| is_type(*a))?, "name")?;
        return Some(match named {
            Some(id) => (site, raw(text, id), Receiver::Named(class.into()), false),
            None => (site, class, Receiver::Local, false),
        });
    }
    let Some((site, named)) = super_constructor(n) else {
        let (site, receiver, argument) = target(text, n)?;
        return Some((site, raw(text, site), receiver, argument));
    };
    let ty = ancestors(n)
        .find(|a| is_type(*a))?
        .child_by_field_name("superclass")?
        .child_by_field_name("type")?;
    let mut ids = children(ty).filter(|v| v.kind() == "type_identifier");
    let first = ids.next()?;
    let second = ids.next();
    let class = raw(text, second.unwrap_or(first));
    let prefix = second.map(|_| raw(text, first));
    let (name, receiver) = if let Some(method) = named {
        (
            raw(text, method),
            Receiver::Named(prefix.map_or_else(|| class.into(), |p| format!("{p}.{class}"))),
        )
    } else {
        (
            class,
            prefix.map_or(Receiver::Local, |p| Receiver::Named(p.into())),
        )
    };
    Some((site, name, receiver, false))
}

pub fn collect(
    m: &mut Module,
    text: &str,
    tree: Node,
    observe: impl FnMut(&mut Module, &str, Node, &str),
) {
    scan(m, text, tree, observe, false);
}

fn scan(
    m: &mut Module,
    text: &str,
    tree: Node,
    mut observe: impl FnMut(&mut Module, &str, Node, &str),
    structural_only: bool,
) {
    let aliases = flow::aliases(tree, text);
    let local_route =
        children(tree).any(|n| is_type(n) && field(text, n, "name") == Some("GoRoute"));
    let mut declarations = vec![];
    let mut primary_parameters = HashMap::new();
    let mut scope = codegraph_model::dart::Scope::default();
    let mut facts = inference::Facts::default();
    walk(tree, |n| {
        observe(m, text, n, "dart");
        if let Some((prefix, screen, path)) = route(text, n)
            && m.language.dart_imports.iter().any(|i| {
                i.uri == "package:go_router/go_router.dart"
                    && i.spec.starts_with("import_specification ")
                    && (!prefix.is_empty() || !local_route)
                    && i.alias == prefix
                    && visible(&i.spec, "GoRoute")
            })
        {
            relation(m, text, screen, "route", raw(text, screen), path);
        }
        if is_type(n)
            && let Some(id) = n.child_by_field_name("name")
        {
            let name = raw(text, id);
            relation(m, text, id, "class", name, n.kind());
            facts.fields.entry(name.into()).or_default().0 = flow::parameters(text, n);
            if let Some(params) = children(n).find(|p| p.kind() == "type_parameters") {
                let bounds: Vec<_> = children(params)
                    .filter_map(|p| p.child_by_field_name("bound"))
                    .filter_map(|v| flow::ty(text, v))
                    .filter(|t| t.1.is_empty())
                    .map(|t| t.0)
                    .collect();
                if !bounds.is_empty() && bounds.len() == params.named_child_count() {
                    scope.bounds.insert(name.into(), bounds);
                }
            }
            if let Some(mixins) = n
                .child_by_field_name("superclass")
                .and_then(|sc| children(sc).find(|v| v.kind() == "mixins"))
            {
                scope.mixins.insert(
                    name.into(),
                    children(mixins)
                        .filter_map(|v| {
                            flow::ty(text, v).map(|t| codegraph_model::dart::Mixin {
                                name: t.0,
                                arguments: t
                                    .1
                                    .into_iter()
                                    .map(|a| if a.1.is_empty() { a.0 } else { String::new() })
                                    .collect(),
                            })
                        })
                        .collect(),
                );
            }
            if n.kind() == "mixin_declaration" {
                let on: Vec<_> = children(n)
                    .filter(|v| v.kind() == "type")
                    .filter_map(|v| flow::ty(text, v).map(|t| t.0))
                    .collect();
                if let Some(first) = on.first() {
                    m.bases.insert(name.into(), first.clone());
                    scope.interfaces.insert(name.into(), on[1..].to_vec());
                }
            }
            if n.kind() == "enum_declaration" {
                facts.units.push(name.into());
            }
            if n.kind() == "extension_declaration"
                && let Some(base) = n
                    .child_by_field_name("class")
                    .and_then(|v| flow::ty(text, v))
            {
                facts.extensions.insert(name.into(), base.0);
            }
            if let Some(base) = n
                .child_by_field_name("superclass")
                .and_then(|v| v.child_by_field_name("type"))
                && let Some(base_ty) = flow::ty(text, base)
            {
                m.bases.insert(name.into(), base_ty.0.clone());
                if matches!(
                    base_ty.0.as_str(),
                    "Notifier" | "StateNotifier" | "AutoDisposeNotifier"
                ) && let Some(arg) = children(base)
                    .find(|a| a.kind() == "type_arguments")
                    .and_then(|a| a.named_child(0))
                {
                    facts
                        .fields
                        .entry(name.into())
                        .or_default()
                        .1
                        .insert("state".into(), inference::Ty::named(raw(text, arg)));
                }
                facts.field_bases.insert(name.into(), base_ty);
                relation(m, text, base, "extends", name, raw(text, base));
            }
            if let Some(list) = n.child_by_field_name("interfaces") {
                scope
                    .interfaces
                    .entry(name.into())
                    .or_default()
                    .extend(children(list).filter_map(|v| flow::ty(text, v).map(|t| t.0)));
                for t in children(list) {
                    relation(m, text, t, "implements", name, raw(text, t));
                }
            }
            let primary = children(n).find(|v| v.kind() == "primary_constructor");
            if n.kind() == "class_declaration"
                && (primary.is_some()
                    || !n.child_by_field_name("body").is_some_and(|b| {
                        children(b).any(|member| {
                            children(member).any(|decl| {
                                children(decl).any(|sig| {
                                    sig.kind().contains("constructor_signature")
                                        || sig.kind() == "method_signature"
                                            && sig.named_child(0).is_some_and(|s| {
                                                s.kind().contains("constructor_signature")
                                            })
                                })
                            })
                        })
                    }))
            {
                let named = primary
                    .and_then(|v| v.child_by_field_name("name"))
                    .filter(|v| raw(text, *v) != "new");
                let site = named.unwrap_or(id);
                let decl = primary
                    .and_then(|_| codegraph_dart_syntax::primary_body(n))
                    .or(primary)
                    .unwrap_or(id);
                if let Some(params) = primary.and_then(|v| v.child_by_field_name("parameters")) {
                    if decl.kind() != "primary_constructor" {
                        primary_parameters.insert(declarations.len(), params);
                    }
                    flow::primary_fields(&mut facts, text, params, name);
                    callbacks::primary(&mut facts, declarations.len(), text, params, &aliases);
                }
                facts.returns.insert(
                    declarations.len(),
                    inference::Signature {
                        output: inference::Ty::named(name),
                        generics: flow::parameters(text, n),
                        ..Default::default()
                    },
                );
                relation(m, text, site, "constructor", raw(text, site), name);
                declarations.push((site, decl, if named.is_some() { name } else { "" }));
            }
        } else if n.kind() == "type_alias"
            && let Some(name) = n.named_child(0)
            && children(n).any(|v| {
                v.kind() == "type" && v.named_child(0).is_some_and(|t| t.kind() == "record_type")
            })
        {
            // A named record used by an extension must retain its library identity.
            let label = raw(text, name);
            relation(m, text, name, "type_alias", label, "record");
            facts.fields.entry(label.into()).or_default().0 = flow::parameters(text, n);
        } else if matches!(
            n.kind(),
            "import_specification" | "library_export" | "part_directive" | "part_of_directive"
        ) {
            if let Some(uri) = n.child_by_field_name("uri").or_else(|| n.named_child(0)) {
                let uri = if uri.kind() == "configurable_uri" {
                    // A conditional directive cannot select a platform statically.
                    if uri.named_child_count() != 1 {
                        return;
                    }
                    uri.named_child(0).unwrap_or(uri)
                } else {
                    uri
                };
                let src = raw(text, uri).trim_matches(['\'', '"']);
                let alias = field(text, n, "alias").unwrap_or("");
                relation(
                    m,
                    text,
                    uri,
                    if n.kind() == "library_export" {
                        "export"
                    } else {
                        "import"
                    },
                    src,
                    alias,
                );
                let filters = children(n)
                    .filter(|c| c.kind() == "combinator")
                    .map(|v| raw(text, v))
                    .collect::<Vec<_>>()
                    .join(" ");
                m.language.dart_imports.push(Import {
                    uri: src.into(),
                    alias: alias.into(),
                    spec: format!("{} {filters}", n.kind()),
                    path: None,
                });
            }
        } else if matches!(
            n.kind(),
            "initialized_identifier" | "static_final_declaration"
        ) && n.parent().is_some_and(|v| {
            matches!(
                v.kind(),
                "static_final_declaration_list" | "initialized_identifier_list"
            )
        }) {
            let owner = ancestors(n)
                .find(|v| is_type(*v))
                .and_then(|v| field(text, v, "name"))
                .unwrap_or("");
            flow::field_type(&mut facts, text, n, owner);
            if initializer(n)
                && let Some(id) = n.child_by_field_name("name")
            {
                relation(m, text, id, "initializer", raw(text, id), owner);
                declarations.push((id, n, owner));
            }
        } else if (signature(n) || n.kind() == "operator_signature")
            && let Some(id) = n
                .child_by_field_name("operator")
                .or_else(|| children(n).filter(|c| c.kind() == "identifier").last())
        {
            let Some(decl) = ancestors(n).find(|c| {
                matches!(
                    c.kind(),
                    "function_declaration"
                        | "getter_declaration"
                        | "method_declaration"
                        | "declaration"
                        | "local_function_declaration"
                )
            }) else {
                return;
            };
            let owner = ancestors(n)
                .find(|v| is_type(*v))
                .and_then(|v| field(text, v, "name"))
                .unwrap_or("");
            if n.kind().ends_with("constructor_signature") {
                relation(m, text, id, "constructor", raw(text, id), owner);
            } else if matches!(n.kind(), "getter_signature" | "setter_signature") {
                relation(m, text, id, "accessor", raw(text, id), owner);
            }
            if decl.kind() == "local_function_declaration"
                && let Some(block) = ancestors(decl).find(|a| a.kind() == "block")
                && let Some(last) = block.child(block.child_count().saturating_sub(1) as _)
            {
                scope.local_blocks.push((
                    declarations.len(),
                    codegraph_model::dart::Block {
                        start: coordinates(text, block),
                        end: coordinates(text, last),
                    },
                ));
            }
            flow::output(&mut facts, text, n, declarations.len(), owner, &aliases);
            declarations.push((id, decl, if raw(text, id) == owner { "" } else { owner }));
        }
    });
    // Native provides its own declarations and calls. Keep structural relations
    // and imports, without scheduling Syntax inference or dependency parsing.
    if structural_only {
        return;
    }
    m.language.dart_scope = Some(Box::new(scope));
    let test = codegraph_project::is_test_file(&m.path);
    let mut captures = HashMap::new();
    for (index, (id, decl, owner)) in declarations.into_iter().enumerate() {
        let init = initializer(decl);
        let (line, col) = coordinates(text, id);
        let mut calls = vec![];
        let context = if owner.is_empty() {
            ancestors(decl)
                .find(|v| is_type(*v))
                .and_then(|v| field(text, v, "name"))
                .unwrap_or("")
        } else {
            owner
        };
        let (parent, mut flow) = captures
            .remove(&decl.start_byte())
            .unwrap_or_else(|| (None, flow::Scope::new(context)));
        flow.bind_bounds(text, decl);
        // Initializers see primary parameters even when they do not declare fields.
        let params = primary_parameters.remove(&index).or_else(|| {
            if !init {
                return None;
            }
            let class = ancestors(decl).find(|a| is_type(*a))?;
            children(class)
                .find(|a| a.kind() == "primary_constructor")?
                .child_by_field_name("parameters")
        });
        if init && let Some(params) = params {
            flow.initializer_parameters(text, params, &mut facts);
        }
        for section in params.filter(|_| !init).into_iter().chain([decl]) {
            codegraph_syntax::walk_pruned(section, |n| {
                flow.visit(text, n, &mut facts);
                if n != decl && n.kind() == "local_function_declaration" {
                    captures.insert(n.start_byte(), (Some(index), flow.capture()));
                    return false;
                }
                let candidate = call_site(text, n);
                if let Some((site, name, receiver, argument)) = candidate {
                    let (name, receiver) = if receiver == Receiver::Local && flow.bound(name) {
                        if argument {
                            return true;
                        }
                        ("call", flow.callable_receiver(name))
                    } else {
                        (
                            name,
                            flow.receiver(text, n, &mut facts, receiver, &m.language.dart_imports),
                        )
                    };
                    // A provider factory or a route builder runs after registration.
                    let lambda_body = init
                        && !argument
                        && ancestors(n).take_while(|a| *a != decl).any(|a| {
                            a.kind() == "function_expression"
                                && !codegraph_dart_syntax::immediately_invoked(a)
                        });
                    let (line, col) = coordinates(text, site);
                    calls.push(Call {
                        confirmed: false,
                        displaced: None,
                        context_manager: false,
                        file_mode: None,
                        operation: None,
                        effect: None,
                        name: name.into(),
                        line,
                        col,
                        render: false,
                        callback: argument || lambda_body,
                        lambda_body,
                        via: None,
                        immediate: false,
                        receiver,
                        to: None,
                    });
                }
                true
            });
        }
        m.functions.push(Function {
            name: raw(text, id).into(),
            owner: owner.into(),
            line,
            col,
            end: decl.end_position().row + 1,
            test,
            parent,
            invokes_first: false,
            flow: vec![],
            calls,
        });
    }
    m.facts = Some(Box::new(facts));
}

pub fn link(files: &mut [Module], configs: &BTreeMap<PathBuf, config::ConfigFile>) {
    for m in files
        .iter_mut()
        .filter(|m| language(&m.path) == Some("dart"))
    {
        // Look up declaration roles by position during resolution, including cached files.
        m.relations.sort_by_key(|r| (r.line, r.column));
        for import in &mut m.language.dart_imports {
            import.path = None;
            let src = &import.uri;
            let Some(parent) = m.path.parent() else {
                continue;
            };
            let path = if let Some(pkg) = src.strip_prefix("package:") {
                let Some((name, file)) = pkg.split_once('/') else {
                    continue;
                };
                let Some(root) = parent
                    .ancestors()
                    .find(|p| configs.contains_key(&p.join("pubspec.yaml")))
                else {
                    continue;
                };
                if configs[&root.join("pubspec.yaml")].dart_package.as_deref() != Some(name) {
                    continue;
                }
                root.join("lib").join(file)
            } else {
                parent.join(src)
            };
            import.path =
                indexed_path(&path).filter(|p| p.extension().is_some_and(|e| e == "dart"));
        }
    }
    // Validate both directions once for name resolution and type inference.
    let mut edges = std::collections::HashSet::new();
    for m in files.iter() {
        for v in &m.language.dart_imports {
            if let Some(path) = &v.path
                && (v.spec.starts_with("part_directive ")
                    || v.spec.starts_with("part_of_directive "))
            {
                edges.insert((
                    m.path.clone(),
                    path.clone(),
                    v.spec.starts_with("part_directive "),
                ));
            }
        }
    }
    for m in files {
        for v in &mut m.language.dart_imports {
            if let Some(path) = &v.path
                && (v.spec.starts_with("part_directive ")
                    || v.spec.starts_with("part_of_directive "))
                && !edges.contains(&(
                    path.clone(),
                    m.path.clone(),
                    v.spec.starts_with("part_of_directive "),
                ))
            {
                v.path = None;
            }
        }
    }
}
pub fn visible(spec: &str, symbol: &str) -> bool {
    if symbol.starts_with('_') {
        return false;
    }
    let mut show = None;
    for token in spec.split([',', ' ', '\n', '\t', '\r']).skip(1) {
        match token {
            "show" => {
                if show == Some(false) {
                    return false;
                }
                show = Some(false);
            }
            "hide" => {
                if show == Some(false) {
                    return false;
                }
                show = None;
            }
            t if t == symbol => {
                if show.is_some() {
                    show = Some(true)
                } else {
                    return false;
                }
            }
            _ => {}
        }
    }
    show != Some(false)
}

// A generated part is visible through its library only if both directives agree.
fn library<'a>(
    g: &'a Graph,
    part: &'a Module,
    paths: &HashMap<PathBuf, usize>,
) -> Option<&'a PathBuf> {
    let parent = part
        .language
        .dart_imports
        .iter()
        .find(|v| v.spec.starts_with("part_of_directive "))?
        .path
        .as_ref()?;
    let lib = &g.files[*paths.get(parent)?];
    lib.language
        .dart_imports
        .iter()
        .any(|v| v.path.as_ref() == Some(&part.path) && v.spec.starts_with("part_directive "))
        .then_some(parent)
}

fn library_id(g: &Graph, file: usize, paths: &HashMap<PathBuf, usize>) -> usize {
    library(g, &g.files[file], paths)
        .and_then(|p| paths.get(p))
        .copied()
        .unwrap_or(file)
}

// Fields and getters are values even if they have executable initializers.
// A class name in an argument position denotes a Type, not a constructor tear-off.
fn callable_target(g: &Graph, id: Id, c: &Call) -> bool {
    let f = g.function(id);
    let relations = &g.files[id.0].relations;
    let at = (f.line, f.col);
    let start = relations.partition_point(|r| (r.line, r.column) < at);
    for r in relations[start..]
        .iter()
        .take_while(|r| (r.line, r.column) == at)
    {
        match r.kind.as_str() {
            "initializer" | "accessor" => return false,
            // A named factory and an instance field can share a name. Only
            // the explicit class receiver can denote a constructor tear-off.
            "constructor" if c.callback && !c.lambda_body => {
                let class = if f.owner.is_empty() {
                    &f.name
                } else {
                    &f.owner
                };
                return matches!(&c.receiver,Receiver::Named(name) if name.rsplit('.').next()==Some(class.as_str()));
            }
            _ => {}
        }
    }
    true
}

pub fn resolve(
    g: &Graph,
    from: Id,
    c: &Call,
    ids: &[Id],
    paths: &HashMap<PathBuf, usize>,
) -> Option<Id> {
    let src = &g.files[from.0];
    let caller = g.function(from);
    let local = |id: Id| library_id(g, id.0, paths) == library_id(g, from.0, paths);
    let allow = |id: Id| callable_target(g, id, c) && (!c.name.starts_with('_') || local(id));
    if c.receiver == Receiver::Local {
        for parent in std::iter::successors(Some(from.1), |i| src.functions.get(*i)?.parent)
            .take(src.functions.len())
        {
            // Anonymous closures share a caller ID. Disambiguate their local
            // functions by the innermost enclosing lexical block at this site.
            let blocks = &src.language.dart_scope.as_ref()?.local_blocks;
            let at = (c.line, c.col);
            let candidates = ids.iter().copied().filter_map(|id| {
                if id.0 != from.0 || g.function(id).parent != Some(parent) {
                    return None;
                }
                let i = blocks.binary_search_by_key(&id.1, |(key, _)| *key).ok()?;
                let block = blocks[i].1;
                (block.start <= at && at < block.end).then_some((block.start, id))
            });
            if let Some(start) = candidates.clone().map(|(start, _)| start).max() {
                return single(candidates.filter_map(|(s, id)| (s == start).then_some(id)));
            }
        }
    }
    if matches!(
        c.receiver,
        Receiver::This | Receiver::Local | Receiver::Super
    ) {
        let owner =
            if caller.owner.is_empty() && src.facts.as_ref()?.fields.contains_key(&caller.name) {
                &caller.name
            } else {
                &caller.owner
            };
        if !owner.is_empty()
            && let Some(id) = libraries::member(
                g,
                paths,
                (from.0, owner.clone()),
                c.receiver == Receiver::Super,
                ids,
            )
        {
            return allow(id).then_some(id);
        }
        if c.receiver != Receiver::Local {
            return None;
        }
    }
    let (prefix, owner) = match &c.receiver {
        Receiver::Local => ("", ""),
        Receiver::Named(label) => {
            let (prefix, ty) = label.split_once('.').unwrap_or(("", label));
            if c.callback && !c.lambda_body && ty == c.name {
                (prefix, "")
            } else if prefix.is_empty()
                && g.files[library_id(g, from.0, paths)]
                    .language
                    .dart_imports
                    .iter()
                    .any(|v| v.alias == *label && !label.is_empty())
            {
                (label.as_str(), "")
            } else {
                (prefix, ty)
            }
        }
        _ => return None,
    };
    let symbol = if owner.is_empty() { &c.name } else { owner };
    let sources = libraries::sources(g, paths, from.0, prefix, symbol);
    single(ids.iter().copied().filter(|&id| {
        let f = g.function(id);
        f.parent.is_none() && f.owner == owner && sources.contains(&id.0) && allow(id)
    }))
}

mod provider;
pub use provider::Provider;
