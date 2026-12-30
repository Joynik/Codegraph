//! Dart syntax facts. Only link receivers supported by local type or import evidence.
pub mod flow;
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
    mut observe: impl FnMut(&mut Module, &str, Node, &str),
) {
    let mut declarations = vec![];
    let mut facts = inference::Facts::default();
    walk(tree, |n| {
        observe(m, text, n, "dart");
        if let Some((prefix, screen, path)) = route(text, n)
            && m.language.dart_imports.iter().any(|i| {
                i.uri == "package:go_router/go_router.dart"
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
            facts.fields.entry(name.into()).or_default();
            if n.kind() == "enum_declaration" {
                facts.units.push(name.into());
            }
            if n.kind() == "extension_declaration"
                && let Some(base) = field(text, n, "class")
            {
                facts.extensions.insert(name.into(), base.into());
            }
            if let Some(base) = n
                .child_by_field_name("superclass")
                .and_then(|v| v.child_by_field_name("type"))
                .and_then(|v| v.named_child(0))
            {
                m.bases.insert(name.into(), raw(text, base).into());
                if matches!(
                    raw(text, base),
                    "Notifier" | "StateNotifier" | "AutoDisposeNotifier"
                ) && let Some(arg) = base
                    .next_named_sibling()
                    .filter(|a| a.kind() == "type_arguments")
                    .and_then(|a| a.named_child(0))
                {
                    facts
                        .fields
                        .entry(name.into())
                        .or_default()
                        .1
                        .insert("state".into(), inference::Ty::named(raw(text, arg)));
                }
                facts
                    .field_bases
                    .insert(name.into(), inference::Ty::named(raw(text, base)));
                relation(m, text, base, "extends", name, raw(text, base));
            }
            if let Some(list) = n.child_by_field_name("interfaces") {
                for t in children(list) {
                    relation(m, text, t, "implements", name, raw(text, t));
                }
            }
            if n.kind() == "class_declaration"
                && !n.child_by_field_name("body").is_some_and(|b| {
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
                })
            {
                facts.returns.insert(
                    declarations.len(),
                    inference::Signature {
                        output: inference::Ty::named(name),
                        ..Default::default()
                    },
                );
                relation(m, text, id, "constructor", name, name);
                declarations.push((id, id, ""));
            }
        } else if matches!(
            n.kind(),
            "import_specification" | "part_directive" | "part_of_directive"
        ) {
            if let Some(uri) = n.child_by_field_name("uri").or_else(|| n.named_child(0)) {
                let src = raw(text, uri).trim_matches(['\'', '"']);
                let alias = field(text, n, "alias").unwrap_or("");
                relation(m, text, uri, "import", src, alias);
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
        } else if signature(n)
            && let Some(id) = children(n).filter(|c| c.kind() == "identifier").last()
        {
            let Some(decl) = ancestors(n).find(|c| {
                matches!(
                    c.kind(),
                    "function_declaration"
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
            flow::output(&mut facts, text, n, declarations.len(), owner);
            declarations.push((id, decl, if raw(text, id) == owner { "" } else { owner }));
        }
    });
    let test = codegraph_project::is_test_file(&m.path);
    let mut captures = HashMap::new();
    for (index, (id, decl, owner)) in declarations.into_iter().enumerate() {
        let init = initializer(decl);
        let (line, col) = coordinates(text, id);
        let mut calls = vec![];
        let (parent, mut flow) = captures
            .remove(&decl.start_byte())
            .unwrap_or_else(|| (None, flow::Scope::new(owner)));
        codegraph_syntax::walk_pruned(decl, |n| {
            flow.visit(text, n, &mut facts);
            if n != decl && n.kind() == "local_function_declaration" {
                captures.insert(n.start_byte(), (Some(index), flow.capture()));
                return false;
            }
            let candidate = call_site(text, n);
            if let Some((site, name, receiver, argument)) = candidate {
                if argument && receiver == Receiver::Local && flow.bound(name) {
                    return true;
                }
                let receiver = flow.receiver(text, n, &mut facts, receiver);
                // A provider factory or a route builder runs after registration.
                let lambda_body = init
                    && !argument
                    && ancestors(n)
                        .take_while(|a| *a != decl)
                        .any(|a| a.kind() == "function_expression");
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
                return !f.owner.is_empty()
                    && matches!(&c.receiver, Receiver::Named(name) if name.rsplit('.').next() == Some(f.owner.as_str()));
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
    let m = &g.files[from.0];
    let source = library_id(g, from.0, paths);
    let owner = &g.function(from).owner;
    let base = m.bases.get(owner);
    let mut best = 0;
    let mut found = None;
    for &id in ids {
        let f = g.function(id);
        if language(&g.files[id.0].path) != Some("dart") || !callable_target(g, id, c) {
            continue;
        }
        if let Some(parent) = f.parent {
            if id.0 != from.0 || c.receiver != Receiver::Local {
                continue;
            }
            if !std::iter::successors(Some(from.1), |i| m.functions.get(*i)?.parent)
                .take(m.functions.len())
                .any(|i| i == parent)
            {
                continue;
            }
        }
        let path = &g.files[id.0].path;
        let local = id.0 == from.0 || library_id(g, id.0, paths) == source;
        let mut prefix = "";
        if !local {
            let lib = library(g, &g.files[id.0], paths);
            let Some(import) = g.files[source].language.dart_imports.iter().find(|v| {
                let Some(dest) = v.path.as_ref() else {
                    return false;
                };
                if dest != path && Some(dest) != lib {
                    return false;
                }
                if v.spec.starts_with("import_specification ")
                    && (f.name.starts_with('_')
                        || !visible(
                            &v.spec,
                            if f.owner.is_empty() {
                                &f.name
                            } else {
                                &f.owner
                            },
                        ))
                {
                    return false;
                }
                match &c.receiver {
                    Receiver::Named(name) if f.owner.is_empty() => name == &v.alias,
                    Receiver::Named(name) => name.split_once('.').map_or("", |s| s.0) == v.alias,
                    _ => v.alias.is_empty(),
                }
            }) else {
                continue;
            };
            prefix = &import.alias;
        }
        let score = match &c.receiver {
            Receiver::Local if f.parent.is_some() => 5,
            Receiver::Named(name)
                if (!prefix.is_empty() && name == prefix && f.owner.is_empty())
                    || (prefix.is_empty() && name == &f.owner)
                    || (!prefix.is_empty()
                        && name.split_once('.') == Some((prefix, f.owner.as_str()))) =>
            {
                3
            }
            _ if !prefix.is_empty() => continue,
            Receiver::This | Receiver::Local if !owner.is_empty() && &f.owner == owner => 4,
            Receiver::This | Receiver::Local | Receiver::Super if base == Some(&f.owner) => 3,
            Receiver::Local if f.owner.is_empty() => {
                if local {
                    2
                } else {
                    1
                }
            }
            _ => continue,
        };
        if score > best {
            found = Some(id);
            best = score;
        } else if score == best {
            found = None;
        }
    }
    found
}

mod provider;
pub use provider::Provider;
