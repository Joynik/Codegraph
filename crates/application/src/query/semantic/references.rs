//! Collect complete reference lists, then verify individual call targets.
use super::*;
pub(super) fn collect(
    p: &mut Project,
    base: &Path,
    index: &Index,
    layer: &mut Layer,
    previous: Option<Layer>,
    local: impl Fn(Id) -> bool,
    local_files: &HashSet<&Path>,
) -> Result<()> {
    let root = p.root.clone();
    let language = p.lang.clone();
    let lang = language.as_str();
    let g = index.graph()?;
    // Dart records field initializers as callers. A definition lookup on a
    // value passed to a widget must not turn the field into a callback.
    let mut values = HashSet::new();
    let mut classes = HashSet::new();
    if lang == "dart" {
        for m in &g.files {
            for r in &m.relations {
                let set = match r.kind.as_str() {
                    "initializer" | "accessor" => &mut values,
                    "class" => &mut classes,
                    _ => continue,
                };
                set.insert((m.path.as_path(), r.line, r.column));
            }
        }
    }
    let callable = |id: Id| {
        let f = g.function(id);
        local(id) && !values.contains(&(g.files[id.0].path.as_path(), f.line, f.col))
    };
    let names: HashSet<_> = g
        .definitions()
        .filter(|(id, _)| callable(*id))
        .map(|(_, f)| f.name.as_str())
        .collect();
    let mut budget = LIMIT as usize;
    let mut charge = |a: &Point, b: &Point| -> Result<()> {
        budget = budget
            .checked_sub(a.0.as_os_str().len() + b.0.as_os_str().len() + 64)
            .context("semantic layer exceeds memory budget")?;
        Ok(())
    };
    let mut defs = HashMap::new();
    let references = &p.server.caps["referencesProvider"];
    if !crate::profiles::policy(lang).call_sites && (references == true || references.is_object()) {
        layer.references.get_or_insert_default();
    }
    let mut pending = checkpoint::Checkpoint::new(base, &root, lang)?;
    let mut restored = pending.load(layer);
    let resume = restored.as_ref().map_or(0, |(_, cursor, _)| *cursor);
    let mut additional_refs = Vec::new();
    if let Some((prior, _, extra)) = &mut restored {
        for (a, b) in &prior.calls {
            charge(a, b)?;
        }
        for (a, b, _) in extra.iter() {
            charge(a, b)?;
        }
        layer.calls = std::mem::take(&mut prior.calls);
        additional_refs = std::mem::take(extra);
    }
    let mut completed: HashMap<&Point, Vec<(&Point, bool)>> = HashMap::new();
    if let Some((prior, _, _)) = &restored {
        for target in &prior.definitions {
            completed.entry(target).or_default();
        }
        for (site, target, test) in prior.references.iter().flatten() {
            completed.entry(target).or_default().push((site, *test));
        }
    }
    #[cfg(feature = "swift-lsp")]
    let mut swift_sites = if crate::profiles::policy(lang).rebase && layer.references.is_some() {
        previous
            .as_ref()
            .zip(layer.layout.as_ref())
            .and_then(|(old, layout)| p.swift_buffers.reusable(base, g, old, layout))
    } else {
        None
    };
    let saved = if crate::profiles::policy(lang).rebase {
        None
    } else {
        p.semantic_delta
            .take()
            .and_then(|d| d.reusable(base, index, lang, previous.as_ref()?, p))
    };

    // References are expensive for protocol witnesses like SwiftUI body. Only
    // index possible call targets. Other symbols use live lookup.
    let called: HashSet<_> = g
        .definitions()
        .filter(|(id, _)| crate::profiles::policy(lang).rebase && local(*id))
        .flat_map(|(_, f)| f.calls.iter().map(|c| c.name.as_str()))
        .collect();
    // Keep only one extra Swift document open. SourceKit schedules diagnostics
    // for every open file, including files already processed by this pass.
    let mut opened_here: Option<String> = None;
    for (id, f) in g.definitions().filter(|(id, _)| callable(*id)) {
        if restored.is_none() || layer.definitions.len() > completed.len() {
            pending.save(layer, 0, &additional_refs, false)?;
        }
        if crate::profiles::policy(lang).rebase {
            if !called.contains(f.name.as_str())
                || g.files[id.0]
                    .relations
                    .iter()
                    .any(|r| r.kind == "computed-property" && (r.line, r.column) == (f.line, f.col))
            {
                continue;
            }
            #[cfg(feature = "swift-lsp")]
            let target = Point::of(g, id);
            #[cfg(feature = "swift-lsp")]
            if let Some(sites) = swift_sites.as_mut().and_then(|m| m.remove(&target))
                && let Some(refs) = &mut layer.references
            {
                charge(&target, &target)?;
                layer.definitions.push(target.clone());
                for (site, test) in sites {
                    charge(&site, &target)?;
                    refs.push((site, target.clone(), test));
                }
                continue;
            }
            let next = uri_of(&base.join(&g.files[id.0].path))?;
            if opened_here.as_ref().is_some_and(|uri| *uri != next)
                && let Some(uri) = opened_here.take()
            {
                p.server
                    .notify("textDocument/didClose", json!({"textDocument":{"uri":uri}}))?;
                p.opened.remove(&uri);
            }
            if !p.opened.contains(&next) {
                opened_here = Some(next);
            }
        }
        let uri = p.open(&base.join(&g.files[id.0].path))?;
        let line = p.source_line(&uri, f.line - 1)?;
        let ch = utf16(line, f.col)?;
        let target = Point::of(g, id);
        charge(&target, &target)?;
        layer.definitions.push(target.clone());
        // A test title anchors its body in the graph but declares no TS symbol.
        // Calls inside the body still participate in the second pass.
        if crate::profiles::policy(lang).synthetic_tests && f.test && f.name.starts_with("test: ") {
            continue;
        }
        if let Some(refs) = &mut layer.references {
            if let Some(sites) = completed
                .get(&target)
                .or_else(|| saved.as_ref().and_then(|m| m.get(&target)))
            {
                for (site, test) in sites {
                    charge(site, &target)?;
                    refs.push(((*site).clone(), target.clone(), *test));
                }
                defs.insert((uri, f.line - 1, ch), target);
                continue;
            }
            let loc = location(&uri, &json!({"line":f.line-1,"character":ch}));
            let mark = refs.len();
            let reply = p
                .references(loc, |p, uri, pos| {
                    let (site, _) = p.site(uri, pos)?;
                    let test = site.starts_with("[test] ");
                    let Some((file, line, col)) = position(site.trim_start_matches("[test] "))
                    else {
                        return Ok(());
                    };
                    let path = root.join(file);
                    let Ok(path) = path.strip_prefix(base) else {
                        return Ok(());
                    };
                    if local_files.contains(path) {
                        let source = Point(path.to_owned(), line, col);
                        if source != target {
                            charge(&source, &target)?;
                            refs.push((source, target.clone(), test));
                        }
                    }
                    Ok(())
                })
                .with_context(|| format!("references for {}", f.label()));
            if let Err(e) = reply {
                refs.truncate(mark);
                layer.definitions.pop();
                if resume == 0 {
                    pending.save(layer, 0, &additional_refs, true)?;
                }
                return Err(e);
            }
        }
        defs.insert((uri, f.line - 1, ch), target);
    }
    if let Some(uri) = opened_here {
        p.server
            .notify("textDocument/didClose", json!({"textDocument":{"uri":uri}}))?;
        p.opened.remove(&uri);
    }
    // Reuse a saved target only if the current references still identify
    // that exact call site uniquely. Overloads and changed bindings need definition.
    let mut current = HashMap::new();
    for (site, target, _) in layer.references.iter().flatten() {
        current
            .entry(site)
            .and_modify(|v: &mut Option<&Point>| {
                if *v != Some(target) {
                    *v = None;
                }
            })
            .or_insert(Some(target));
    }
    let mut cursor = 0;
    let reusable: HashMap<_, _> = previous
        .iter()
        .flat_map(|l| l.calls.iter())
        .filter(|(site, to)| current.get(site) == Some(&Some(to)))
        .map(|(s, t)| (s, t))
        .collect();
    for (id, f) in g.definitions().filter(|(id, _)| local(*id)) {
        let path = &g.files[id.0].path;
        let uri = if crate::profiles::policy(lang).rebase && layer.references.is_some() {
            uri_of(&base.join(path))?
        } else {
            p.open(&base.join(path))?
        };
        for c in f.calls.iter().filter(|c| {
            names.contains(c.name.as_str())
                || crate::profiles::policy(lang).probe_resolved && c.to.is_some()
        }) {
            if cursor < resume {
                cursor += 1;
                continue;
            }
            pending.save(layer, cursor, &additional_refs, false)?;
            cursor += 1;
            let site = Point(path.clone(), c.line, c.col);
            // Swift references describe the identifier of the resolved overload. Join only
            // unique references at parser-confirmed call sites, never arbitrary name uses.
            if crate::profiles::policy(lang).rebase && layer.references.is_some() {
                if let Some(Some(to)) = current.get(&site) {
                    charge(&site, to)?;
                    layer.calls.push((site, (*to).clone()));
                }
                continue;
            }
            // Require both the current server reference and the syntax target.
            // Ambiguous references and conflicting targets need definition lookup.
            if crate::profiles::policy(lang).synthetic_tests
                && let Some(id) = c.to
                && let Some(Some(to)) = current.get(&site)
                && **to == Point::of(g, id)
            {
                charge(&site, to)?;
                layer.calls.push((site, (*to).clone()));
                continue;
            }
            if let Some(to) = reusable.get(&site) {
                charge(&site, to)?;
                layer.calls.push((site, (*to).clone()));
                continue;
            }
            let line = p.source_line(&uri, c.line - 1)?;
            let pos = json!({"line":c.line-1,"character":utf16(line,c.col)?});
            let reply = match p
                .server
                .call("textDocument/definition", location(&uri, &pos))
            {
                Ok(value) => value,
                Err(e) => {
                    pending.save(layer, cursor - 1, &additional_refs, true)?;
                    return Err(e);
                }
            };
            let d = match reply.as_array().map(Vec::as_slice) {
                Some([one]) => one,
                Some(_) => continue,
                None => &reply,
            };
            let (u, pos) = definition_site(d);
            if let (Some(u), Some(row), Some(col)) =
                (u.as_str(), pos["line"].as_u64(), pos["character"].as_u64())
                && let Some(target) = defs.get(&(u.to_owned(), row as usize, col as usize))
            {
                // A bare Dart class argument is a Type. For Foo.new the
                // constructor reference has both Foo as name and as receiver.
                if c.callback
                    && !c.lambda_body
                    && !matches!(&c.receiver, codegraph_api::Receiver::Named(owner)
                        if owner.rsplit('.').next()==Some(c.name.as_str()))
                    && classes.contains(&(target.0.as_path(), target.1, target.2))
                {
                    continue;
                }
                // Servers can omit calls through re-exported aliases from references.
                // Only supplement missing sites backed by a unique definition.
                if crate::profiles::policy(lang).supplement_aliases
                    && layer.references.is_some()
                    && !current.contains_key(&site)
                {
                    charge(&site, target)?;
                    additional_refs.push((site.clone(), target.clone(), f.test));
                }
                charge(&site, target)?;
                layer.calls.push((site, target.clone()));
            }
        }
    }
    if let Some(refs) = &mut layer.references {
        refs.extend(additional_refs);
    }
    Ok(())
}
