//! Syntactic Rust dispatch evidence. A variant is not a callable function.
use super::*;
use codegraph::graph::MatchesTarget;
pub fn variant(index: &Index, args: &Args, target: &str) -> Option<Report> {
    if !matches!(
        args.mode,
        Mode::Impact | Mode::Callers | Mode::Callees | Mode::Def
    ) || args
        .lang
        .as_deref()
        .is_some_and(|l| codegraph_languages::query(l).dispatch.is_none())
        || position(target).is_some()
        || !target.contains('.')
    {
        return None;
    }
    let g = index.graph().ok()?;
    let mut defs = g.files.iter().flat_map(|m| {
        m.relations
            .iter()
            .filter(move |r| {
                r.symbol == target
                    && language(&m.path)
                        .is_some_and(|l| codegraph_languages::query(l).dispatch == Some(&r.kind))
            })
            .map(move |r| (m, r))
    });
    let (module, def) = defs.next()?;
    if defs.next().is_some()
        || g.definitions().any(|(id, f)| {
            f.matches_target(&g.files[id.0].path, target)
                && args
                    .lang
                    .as_deref()
                    .is_none_or(|l| language(&g.files[id.0].path) == Some(l))
        })
    {
        return None;
    }
    let mut out = Report::default();
    out.add(
        args,
        target,
        "variantgraph",
        target,
        format!("{}:{}:{}", module.path.display(), def.line, def.column),
        String::new(),
    );
    if args.mode == Mode::Def {
        return Some(out);
    }
    let lang = language(&module.path)?;
    let mut seeds = Vec::new();
    for m in &g.files {
        if m.incomplete || language(&m.path) != Some(lang) {
            continue;
        }
        for relation in m.relations.iter().filter(|r| {
            r.symbol == target && codegraph::graph::dispatch_kind(lang, &r.kind).is_some()
        }) {
            let line = relation.line;
            let col = relation.column;
            let owner = m
                .functions
                .iter()
                .filter(|f| f.line <= line && line <= f.end)
                .min_by_key(|f| f.end - f.line);
            if !args.tests && owner.is_some_and(|f| f.test) {
                continue;
            }
            let site = format!("{}:{line}:{col}", m.path.display());
            if codegraph::graph::dispatch_kind(lang, &relation.kind)? {
                out.add(
                    args,
                    target,
                    "matchgraph",
                    &relation.detail,
                    site,
                    String::new(),
                );
            } else if args.mode != Mode::Callers {
                let call = m
                    .functions
                    .iter()
                    .flat_map(|f| &f.calls)
                    .find(|c| c.line == line && c.col == col && !c.callback);
                if let Some(id) = call.and_then(|c| c.to) {
                    seeds.push((id, 1));
                    out.add(
                        args,
                        target,
                        "branchgraph",
                        &g.function(id).label(),
                        site,
                        String::new(),
                    );
                } else {
                    out.add(
                        args,
                        target,
                        "branch?graph",
                        &relation.detail,
                        site,
                        String::new(),
                    );
                }
            }
        }
    }
    if args.effects {
        out.effect_paths(g, target, args, seeds);
    }
    Some(out)
}
