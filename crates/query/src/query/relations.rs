use super::*;

pub fn relations(base: &Path, args: &Args) -> Result<Report> {
    let index = if args.safe {
        Index::isolated(base)?
    } else {
        Index::require(base)?
    };
    let graph = index.graph()?;
    let enriched = semantic::resources::rows(&index, base, args);
    let mut batch = Report::default();
    let mut names = args.targets.clone();
    if names.is_empty() {
        names.push("*".into());
    }
    for name in names {
        let mut report = Report::default();
        let mut found = false;
        let mut emit =
            |kind: &str, symbol: &str, detail: &str, file: &Path, line: usize, col: usize| {
                let path = file.to_string_lossy();
                let filter = codegraph::graph::interop::kind(&name)
                    || name == "interop"
                    || codegraph::graph::resources::dom_edge(&name)
                    || matches!(
                        name.as_str(),
                        "config"
                            | "compiles"
                            | "embeds"
                            | "launches"
                            | "stylesheet"
                            | "script"
                            | "hyperlink"
                            | "css-import"
                            | "css-variant"
                            | "selector"
                            | "selector-candidate"
                            | "dom-id"
                            | "dom-class"
                            | "custom-property"
                            | "property-use"
                            | "property-candidate"
                            | "lsp-link"
                            | "lsp-property"
                            | "paths"
                            | "import"
                            | "export"
                            | "handler"
                            | "decorator"
                            | "await"
                            | "implements"
                            | "implements-method"
                            | "trait-method"
                            | "extends"
                            | "impl"
                            | "uses-type"
                            | "signature"
                            | "type"
                            | "interface"
                            | "class"
                            | "enum"
                            | "trait"
                            | "struct"
                    );
                if name == "*"
                    || (name == "interop" && codegraph::graph::interop::kind(kind))
                    || name == kind
                    || !filter && (name == symbol || path.contains(&name) || detail.contains(&name))
                {
                    found = true;
                    report.add(
                        args,
                        &name,
                        kind,
                        symbol,
                        format!("{path}:{line}:{col}"),
                        detail.into(),
                    );
                }
            };
        for (file, config) in &graph.configs {
            emit(
                "config",
                file.file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .as_ref(),
                "",
                file,
                1,
                1,
            );
            for r in &config.build_links {
                emit(&r.kind, &r.symbol, &r.detail, file, r.line, r.column);
            }
            for (key, line, col) in config.mappings() {
                emit("paths", key, "", file, line, col);
            }
        }
        for module in &graph.files {
            if args
                .lang
                .as_deref()
                .is_some_and(|l| language(&module.path) != Some(l))
            {
                continue;
            }
            for r in &module.relations {
                emit(
                    &r.kind,
                    &r.symbol,
                    &r.detail,
                    &module.path,
                    r.line,
                    r.column,
                );
            }
        }
        for (path, r) in &enriched {
            emit(&r.kind, &r.symbol, &r.detail, path, r.line, r.column);
        }
        if !found {
            report.add(args, &name, "none", "", String::new(), String::new());
        }
        batch.merge(report, Path::new(""));
    }
    let mut report = batch;
    if let Some(m) = graph.files.iter().find(|m| {
        m.links_incomplete
            && args
                .lang
                .as_deref()
                .is_none_or(|l| language(&m.path) == Some(l))
    }) {
        report.errors.push(format!(
            "{}: relation limit reached, results may be incomplete",
            m.path.display()
        ));
    }
    report.limit(args.max_results as usize);
    Ok(report)
}
