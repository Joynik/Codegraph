//! Store document links as references, never as function calls.
use super::*;

fn local(base: &Path, uri: &str) -> Option<PathBuf> {
    let file = Url::parse(uri).ok()?.to_file_path().ok()?;
    Some(file.strip_prefix(base).ok()?.to_owned())
}
fn point(p: &mut Project, file: &Path, uri: &str, pos: &Value) -> Result<Point> {
    let row = pos["line"].as_u64().context("missing link line")? as usize;
    let offset = pos["character"].as_u64().context("missing link column")? as usize;
    let line = p.source_line(uri, row)?;
    let prefix = String::from_utf16(&line.encode_utf16().take(offset).collect::<Vec<_>>())?;
    ensure!(
        prefix.encode_utf16().count() == offset,
        "invalid document link"
    );
    Ok(Point(file.to_owned(), row + 1, prefix.chars().count() + 1))
}
pub(super) fn collect(p: &mut Project, base: &Path, g: &Graph, layer: &mut Layer) -> Result<()> {
    let files: HashSet<_> = g.files.iter().map(|m| &m.path).collect();
    let links = &p.server.caps["documentLinkProvider"];
    let links = links == true || links.is_object();
    let mut budget = LIMIT as usize;
    let mut defs = HashSet::new();
    let refs = layer.references.get_or_insert_default();
    let mut record = |site: Point, target: Point| -> Result<()> {
        budget = budget
            .checked_sub(site.0.as_os_str().len() + target.0.as_os_str().len() * 2 + 192)
            .context("resource layer exceeds memory budget")?;
        defs.insert(target.clone());
        refs.push((site, target, false));
        Ok(())
    };
    for m in &g.files {
        if language(&m.path) != Some(p.lang.as_str()) {
            continue;
        }
        let uri = p.open(&base.join(&m.path))?;
        if links {
            let reply = p.server.call(
                "textDocument/documentLink",
                json!({"textDocument":{"uri":uri}}),
            )?;
            for link in reply.as_array().into_iter().flatten() {
                if let Some(target) = link["target"]
                    .as_str()
                    .and_then(|u| local(base, u))
                    .filter(|v| files.contains(v) && v != &m.path)
                {
                    let site = point(p, &m.path, &uri, &link["range"]["start"])?;
                    record(site, Point(target, 1, 1))?;
                }
            }
        }
        let provider = &p.server.caps["definitionProvider"];
        if provider != true && !provider.is_object() {
            continue;
        }
        for r in m.relations.iter().filter(|r| r.kind == "property-use") {
            let offset = utf16(p.source_line(&uri, r.line - 1)?, r.column)?;
            let reply = p.server.call(
                "textDocument/definition",
                location(&uri, &json!({"line":r.line-1,"character":offset})),
            )?;
            let d = match reply.as_array().map(Vec::as_slice) {
                Some([one]) => one,
                Some(_) => continue,
                None => &reply,
            };
            let (u, pos) = definition_site(d);
            if u.as_str() == Some(&uri) {
                let target = point(p, &m.path, &uri, pos)?;
                if m.relations.iter().any(|v| {
                    v.kind == "custom-property"
                        && v.symbol == r.symbol
                        && (v.line, v.column) == (target.1, target.2)
                }) {
                    record(Point(m.path.clone(), r.line, r.column), target)?;
                }
            }
        }
    }
    layer.definitions = defs.into_iter().collect();
    layer
        .definitions
        .sort_by(|a, b| (&a.0, a.1, a.2).cmp(&(&b.0, b.1, b.2)));
    Ok(())
}

pub(in crate::query) fn rows(
    index: &Index,
    base: &Path,
    args: &Args,
) -> Vec<(PathBuf, codegraph::graph::Relation)> {
    let mut rows = vec![];
    let Ok(g) = index.graph() else { return rows };
    for lang in codegraph::graph::resources::LANGUAGES {
        if !args.saved(lang) || args.lang.as_deref().is_some_and(|l| l != lang) {
            continue;
        }
        let Some(layer) = path(base, base, lang)
            .ok()
            .and_then(|p| read(&p).ok())
            .filter(|l| {
                l.key == index.semantic_key(lang) && l.compatible(base, base, lang, args, index)
            })
        else {
            continue;
        };
        for (Point(file, line, column), target, _) in layer.references.into_iter().flatten() {
            if g.files.binary_search_by(|m| m.path.cmp(&target.0)).is_err() {
                continue;
            }
            let kind = if file == target.0 {
                "lsp-property"
            } else {
                "lsp-link"
            };
            rows.push((
                file,
                codegraph::graph::Relation {
                    line,
                    column,
                    kind: kind.into(),
                    symbol: target.0.display().to_string(),
                    detail: target.site(),
                },
            ));
        }
    }
    rows
}

// Resource references can cross workspace languages. Keep possible selector
// matches separate from exact resource links and server-backed definitions.
pub(super) fn lookup(g: &Graph, base: &Path, target: &str, args: &Args) -> Option<Report> {
    let (file, line, col) = position(target)?;
    let file = base.join(file);
    let file = file.strip_prefix(base).ok()?;
    let mut out = Report::default();
    for m in &g.files {
        if args.mode == Mode::Def && m.path != file {
            continue;
        }
        for r in &m.relations {
            let candidate = matches!(r.kind.as_str(), "selector-candidate" | "property-candidate");
            let dom = codegraph::graph::resources::dom_edge(&r.kind);
            let dest = if candidate || dom {
                position(&r.detail)?
            } else if codegraph::graph::resources::resource(&r.kind) && !r.detail.is_empty() {
                (Path::new(&r.detail), 1, 1)
            } else {
                continue;
            };
            let source = (m.path.as_path(), r.line, r.column);
            let (path, row, column, kind) = match args.mode {
                Mode::Def if source == (file, line, col) => (dest.0, dest.1, dest.2, "def"),
                Mode::Refs if dest == (file, line, col) => (source.0, source.1, source.2, "ref"),
                _ => continue,
            };
            out.add(
                args,
                target,
                if candidate || dom { &r.kind } else { kind },
                &r.symbol,
                format!("{}:{row}:{column}", path.display()),
                String::new(),
            );
        }
    }
    if out.rows.is_empty() {
        return None;
    }
    out.limit(args.max_results as usize);
    Some(out)
}
