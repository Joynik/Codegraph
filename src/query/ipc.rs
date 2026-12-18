//! IPC sites are relative to the search root, even for a nested Rust workspace.
use super::*;
use codegraph::{
    graph::{Graph, Id},
    tauri::Edge,
};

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
    report.capture_index(base, args.context as usize)?;
    Ok(report)
}

impl Report {
    pub(super) fn edge(&mut self, args: &Args, target: &str, kind: &str, edge: &Edge) {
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
        if args.compact
            && let Some(row) = self.rows.get_mut(before)
        {
            row.detail = edge.command.clone();
        }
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
    pub(super) fn bridge_sources(&self, index: &Index, g: &Graph, limit: u64) -> Vec<(Id, u64)> {
        self.rows
            .iter()
            .filter_map(|row| {
                let depth = row.kind.strip_suffix("←ipc")?.parse::<u64>().ok()?;
                if depth >= limit {
                    return None;
                }
                let edge = index
                    .edges
                    .iter()
                    .find(|edge| edge.frontend.location() == row.site)?;
                Some((
                    g.containing(&edge.frontend.file, &edge.caller, edge.frontend.line)?,
                    depth,
                ))
            })
            .collect()
    }
    pub(super) fn bridge_step(
        &mut self,
        index: &Index,
        g: &Graph,
        id: Id,
        target: &str,
        args: &Args,
        depth: u64,
    ) -> Option<()> {
        let f = g.function(id);
        for edge in &index.edges {
            if edge.backend.file == g.files[id.0].path
                && edge.backend.line == f.line
                && edge.command == f.name
            {
                self.edge(args, target, &format!("{depth}←ipc"), edge);
                if depth < args.depth {
                    g.containing(&edge.frontend.file, &edge.caller, edge.frontend.line)?;
                }
            }
        }
        Some(())
    }
    pub(crate) fn capture_index(&mut self, base: &Path, radius: usize) -> Result<()> {
        if radius == 0 {
            return Ok(());
        }
        let mut wanted = HashMap::<&str, Vec<usize>>::new();
        for row in self
            .rows
            .iter()
            .filter(|r| r.is_indexed() || r.kind == "def")
        {
            let Some((file, position)) = split_site(&row.site) else {
                continue;
            };
            let center = position
                .split(':')
                .next()
                .context("missing source row")?
                .parse::<usize>()?;
            let file = file.strip_prefix("[test] ").unwrap_or(file);
            if !self
                .context
                .get(file)
                .is_some_and(|lines| lines.contains_key(&center))
            {
                wanted.entry(file).or_default().push(center);
            }
        }
        for (file, centers) in wanted {
            let source = fs::read_to_string(base.join(file))?;
            let lines = self.context.entry(file.into()).or_default();
            let all: Vec<_> = source.lines().collect();
            for center in centers {
                for n in center.saturating_sub(radius).max(1)..=(center + radius).min(all.len()) {
                    lines.entry(n).or_insert_with(|| all[n - 1].to_owned());
                }
            }
        }
        Ok(())
    }
}
