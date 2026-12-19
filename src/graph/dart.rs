//! Dart syntax facts. Only link receivers supported by local type or import evidence.
pub(super) mod flow;
use super::{extract::coordinates, *};
use crate::syntax::{ancestors, field, raw, walk};
use tree_sitter::Node;

fn children(n: Node) -> impl Iterator<Item = Node> {
    (0..n.named_child_count()).filter_map(move |i| n.named_child(i as _))
}
fn is_type(n: Node) -> bool {
    matches!(
        n.kind(),
        "class_declaration" | "enum_declaration" | "extension_declaration" | "mixin_declaration"
    )
}
fn signature(n: Node) -> bool {
    matches!(
        n.kind(),
        "function_signature"
            | "constructor_signature"
            | "constant_constructor_signature"
            | "factory_constructor_signature"
            | "getter_signature"
            | "setter_signature"
    )
}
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
fn target<'a>(text: &str, n: Node<'a>) -> Option<(Node<'a>, Receiver, bool)> {
    let callback = n.kind() == "named_argument";
    let expr = match n.kind() {
        "call_expression" => n.child_by_field_name("function")?,
        "const_object_expression" | "new_expression" => {
            let ty = n.child_by_field_name("type")?;
            let mut ids = children(ty).filter(|c| c.kind() == "type_identifier");
            let id = ids.next()?;
            return Some(if let Some(method) = ids.next() {
                (method, Receiver::Named(raw(text, id).into()), false)
            } else {
                (id, Receiver::Local, false)
            });
        }
        "named_argument"
            if field(text, n, "name")
                .or_else(|| n.named_child(0).map(|v| raw(text, v)))
                .is_some_and(|v| {
                    v.starts_with("on") || v.starts_with("builder") || v.starts_with("itemBuilder")
                }) =>
        {
            n.named_child(1)?
        }
        _ => return None,
    };
    if expr.kind() == "identifier" {
        return Some((expr, Receiver::Local, callback));
    }
    let id = expr.child_by_field_name("property")?;
    // Never copy the source of a receiver chain into the persistent index.
    let receiver = match expr.child_by_field_name("object") {
        Some(obj) if obj.kind() == "identifier" => Receiver::Named(raw(text, obj).into()),
        _ if raw(text, expr).starts_with("this.") => Receiver::This,
        _ if raw(text, expr).starts_with("super.") => Receiver::Super,
        _ => Receiver::Unknown,
    };
    Some((id, receiver, callback))
}
pub(super) fn collect(m: &mut Module, text: &str, tree: Node) {
    let mut declarations = vec![];
    let mut facts = inference::Facts::default();
    walk(tree, |n| {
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
                m.imports.insert(
                    src.into(),
                    (alias.into(), format!("{} {filters}", n.kind())),
                );
            }
        } else if matches!(
            n.kind(),
            "initialized_identifier" | "static_final_declaration"
        ) {
            let owner = ancestors(n)
                .find(|v| is_type(*v))
                .and_then(|v| field(text, v, "name"))
                .unwrap_or("");
            flow::field_type(&mut facts, text, n, owner);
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
            flow::output(&mut facts, text, n, declarations.len(), owner);
            declarations.push((id, decl, if raw(text, id) == owner { "" } else { owner }));
        }
    });
    let test = crate::is_test_file(&m.path);
    let mut captures = HashMap::new();
    for (id, decl, owner) in declarations {
        let (line, col) = coordinates(text, id);
        let mut calls = vec![];
        let mut flow = captures
            .remove(&decl.start_byte())
            .unwrap_or_else(|| flow::Scope::new(owner));
        crate::syntax::walk_pruned(decl, |n| {
            flow.visit(text, n, &mut facts);
            if n != decl && n.kind() == "local_function_declaration" {
                captures.insert(n.start_byte(), flow.capture());
                return false;
            }
            if let Some((site, receiver, callback)) = target(text, n) {
                let receiver = flow.receiver(text, n, &mut facts, receiver);
                let (line, col) = coordinates(text, site);
                calls.push(Call {
                    confirmed: false,
                    displaced: None,
                    context_manager: false,
                    file_mode: None,
                    operation: None,
                    effect: None,
                    name: raw(text, site).into(),
                    line,
                    col,
                    render: false,
                    callback,
                    lambda_body: false,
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
            parent: None,
            invokes_first: false,
            flow: vec![],
            calls,
        });
    }
    m.facts = Some(Box::new(facts));
}

pub(super) fn link(files: &mut [Module], configs: &BTreeMap<PathBuf, config::ConfigFile>) {
    for m in files
        .iter_mut()
        .filter(|m| language(&m.path) == Some("dart"))
    {
        m.child_paths.clear();
        for src in m.imports.keys() {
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
            let mut result = PathBuf::new();
            let valid = path.components().all(|c| match c {
                std::path::Component::ParentDir => result.pop(),
                std::path::Component::Normal(name) => {
                    result.push(name);
                    true
                }
                std::path::Component::CurDir => true,
                _ => false,
            });
            if valid && result.extension().is_some_and(|e| e == "dart") {
                m.child_paths.insert(src.clone(), result);
            }
        }
    }
}
fn visible(spec: &str, symbol: &str) -> bool {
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
    let (_, parent) = part
        .child_paths
        .iter()
        .find(|(src, _)| part.imports[*src].1.starts_with("part_of_directive "))?;
    let lib = &g.files[*paths.get(parent)?];
    lib.child_paths
        .iter()
        .any(|(src, p)| p == &part.path && lib.imports[src].1.starts_with("part_directive "))
        .then_some(parent)
}

pub(super) fn resolve(
    g: &Graph,
    from: Id,
    c: &Call,
    ids: &[Id],
    paths: &HashMap<PathBuf, usize>,
) -> Option<Id> {
    let m = &g.files[from.0];
    let owner = &g.function(from).owner;
    let base = m.bases.get(owner);
    let mut best = 0;
    let mut found = None;
    for &id in ids {
        let f = g.function(id);
        if language(&g.files[id.0].path) != Some("dart") {
            continue;
        }
        let path = &g.files[id.0].path;
        let local = id.0 == from.0;
        let mut prefix = "";
        if !local {
            let Some(src) = m
                .child_paths
                .iter()
                .find(|(_, p)| *p == path)
                .or_else(|| {
                    let lib = library(g, &g.files[id.0], paths)?;
                    m.child_paths.iter().find(|(_, p)| *p == lib)
                })
                .map(|(s, _)| s)
            else {
                continue;
            };
            let (alias, kind) = &m.imports[src];
            if kind.starts_with("import_specification ")
                && (f.name.starts_with('_')
                    || !visible(
                        kind,
                        if f.owner.is_empty() {
                            &f.name
                        } else {
                            &f.owner
                        },
                    ))
            {
                continue;
            }
            prefix = alias;
        }
        let score = match &c.receiver {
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
