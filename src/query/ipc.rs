//! IPC sites are relative to the search root, even for a nested Rust workspace.
use super::*;
use codegraph::tauri::Edge;

pub fn ipc(base: &Path, args: &Args) -> Result<Report> {
    let index = Index::require(base)?;
    let mut report = Report::default();
    let mut names = args.targets.clone();
    if names.is_empty() {
        names.push("*".to_string())
    }
    for name in names {
        let mut found = false;
        for edge in &index.edges {
            if name == "*" || edge.command == name || edge.caller == name {
                report.edge(args, &name, "ipc", edge);
                found = true;
            }
        }
        if !found {
            report.add(args, &name, "none", "", String::new(), String::new());
        }
    }
    report.limit(args.max_results as usize);
    report.capture_ipc(base, args.context as usize)?;
    Ok(report)
}

impl Report {
    fn edge(&mut self, args: &Args, target: &str, kind: &str, edge: &Edge) {
        let before = self.rows.len();
        self.add(
            args,
            target,
            kind,
            &edge.caller,
            edge.frontend.location(),
            format!(
                "→ {} {} via {}",
                edge.command,
                edge.backend.location(),
                edge.registration.location()
            ),
        );
        if args.json
            && let Some(row) = self.rows.get_mut(before)
        {
            row.detail.clear();
            row.tauri = Some(IpcDestination {
                command: edge.command.clone(),
                definition: edge.backend.location(),
                registration: edge.registration.location(),
            });
        }
    }
    pub(super) fn incoming_ipc(
        &mut self,
        index: &Index,
        args: &Args,
        target: &str,
        uri: &Value,
        pos: &Value,
        depth: Option<u64>,
    ) {
        let Some((base, file, line)) = args
            .root
            .as_deref()
            .zip(
                uri.as_str()
                    .and_then(|s| Url::parse(s).ok()?.to_file_path().ok()),
            )
            .zip(pos["line"].as_u64())
            .map(|((base, file), line)| (base, file, line))
        else {
            return;
        };
        let Ok(path) = file.strip_prefix(base) else {
            return;
        };
        for edge in &index.edges {
            if edge.backend.file == path
                && edge.backend.line == line as usize + 1
                && pos["character"].as_u64().is_some_and(|offset| {
                    let start = edge.backend.utf16_offset;
                    (start..start + edge.command.encode_utf16().count())
                        .contains(&(offset as usize))
                })
            {
                let label = depth.map_or_else(|| "ipc".to_string(), |n| format!("{n}←ipc"));
                self.edge(args, target, &label, edge);
            }
        }
    }
    pub(crate) fn capture_ipc(&mut self, base: &Path, radius: usize) -> Result<()> {
        if radius == 0 {
            return Ok(());
        }
        for row in self.rows.iter().filter(|r| r.kind.ends_with("ipc")) {
            let Some((file, position)) = split_site(&row.site) else {
                continue;
            };
            let center = position
                .split(':')
                .next()
                .context("missing IPC row")?
                .parse::<usize>()?;
            let source = fs::read_to_string(base.join(file))?;
            let lines = self.context.entry(file.to_owned()).or_default();
            for (i, line) in source
                .lines()
                .enumerate()
                .take(center + radius)
                .skip(center.saturating_sub(radius + 1))
            {
                lines.entry(i + 1).or_insert_with(|| line.to_owned());
            }
        }
        Ok(())
    }
}
