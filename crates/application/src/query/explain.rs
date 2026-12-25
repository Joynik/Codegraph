//! Explain recorded evidence without starting a language server.
use super::*;
use codegraph_semantic_layer::Point;
use std::collections::BTreeMap;

pub fn explain(base: &Path, args: &Args) -> Result<Report> {
    let target = &args.targets[0];
    let (file, line, col) = position(target).context("expected FILE:LINE:COLUMN")?;
    let full = base.join(file).canonicalize()?;
    let path = full
        .strip_prefix(base)
        .context("position outside project")?;
    let mut index = Index::require(base)?;
    let ws = workspace::choose(base, target, args, Some(&index))?;
    let layer = semantic::load(&mut index, base, &ws, args);
    let g = index.graph()?;
    let mut report = Report::default();
    report.coverage(&index, args);
    let Some(m) = g.files.iter().find(|m| m.path == path) else {
        report.errors.push(format!("{target}: file not indexed"));
        return Ok(report);
    };
    let origin = if codegraph::native::active(&ws.1) {
        "native"
    } else {
        "syntax"
    };
    let at = Point(path.to_owned(), line, col);
    if m.incomplete || m.links_incomplete {
        report.errors.push(format!("{target}: incomplete module"));
    }
    let mut choices = BTreeMap::new();
    let mut rejected = HashSet::new();
    let mut names = HashSet::new();
    let conditional = m.conditional_sites.contains(&(line, col));
    for f in &m.functions {
        if (f.line, f.col) == (line, col) {
            report.add(
                args,
                target,
                "declaration",
                &f.label(),
                at.site(),
                format!("{origin} exact declaration"),
            );
            report.capture_index(base, args)?;
            return Ok(report);
        }
        for c in f.calls.iter().filter(|c| (c.line, c.col) == (line, col)) {
            names.insert(c.name.as_str());
            if let Some(id) = c.to {
                let why = if c.confirmed {
                    "saved LSP definition".to_string()
                } else if c.callback {
                    format!("{origin} callback")
                } else if origin == "native" {
                    "native call target".into()
                } else if let Some((source, name)) = m.imports.get(&c.name) {
                    format!("syntax import {name} from {source}")
                } else if g.files[id.0].path == path {
                    "syntax same-file binding".into()
                } else {
                    "syntax cross-file binding".into()
                };
                choices.insert(id, why);
            }
            rejected.extend(c.displaced.as_deref().copied());
        }
    }
    if let Some(layer) = layer {
        let matches: HashSet<_> = layer
            .calls
            .iter()
            .filter(|(site, _)| site == &at)
            .map(|(_, to)| to)
            .chain(
                layer
                    .references
                    .iter()
                    .flatten()
                    .filter(|(site, _, _)| site == &at)
                    .map(|(_, to, _)| to),
            )
            .collect();
        if !matches.is_empty() {
            for (id, _) in g
                .definitions()
                .filter(|(id, _)| matches.contains(&Point::of(g, *id)))
            {
                choices.insert(id, "saved LSP position".to_owned());
            }
        }
    }
    for (&id, why) in &choices {
        report.add(
            args,
            target,
            if conditional {
                "conditional"
            } else if choices.len() > 1 {
                "ambiguous"
            } else {
                "resolved"
            },
            &g.function(id).label(),
            Point::of(g, id).site(),
            why.clone(),
        );
    }
    for edge in index
        .edges
        .iter()
        .filter(|e| e.frontend.file == path && (e.frontend.line, e.frontend.column) == (line, col))
    {
        report.edge(args, target, "ipc", edge);
    }
    if report.rows.is_empty() {
        report.add(
            args,
            target,
            "unresolved",
            "",
            at.site(),
            format!("{origin} no verified target at this position"),
        );
        report.errors.push(format!("{target}: no verified target"));
    }
    for (id, f) in g.definitions() {
        if choices.contains_key(&id) {
            continue;
        }
        let reason = if rejected.contains(&id) {
            "syntax target displaced by saved LSP evidence"
        } else if names.contains(f.name.as_str()) && language(&g.files[id.0].path) == Some(&ws.1) {
            "same name without a resolved edge at this position"
        } else {
            continue;
        };
        report.add(
            args,
            target,
            "rejected",
            &f.label(),
            Point::of(g, id).site(),
            reason.into(),
        );
    }
    report.capture_index(base, args)?;
    Ok(report)
}
