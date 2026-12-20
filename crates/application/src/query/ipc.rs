//! IPC sites are relative to the search root, even for a nested Rust workspace.
use super::*;
use codegraph::{
    bridges::Edge,
    graph::{Graph, Id},
};

pub fn ipc(base: &Path, args: &Args) -> Result<Report> {
    let index = if args.safe {
        Index::isolated(base)?
    } else {
        Index::require(base)?
    };
    let mut batch = Report::default();
    let mut names = args.targets.clone();
    if names.is_empty() {
        names.push("*".to_string())
    }
    for name in names {
        let mut report = Report::default();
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
        batch.merge(report, Path::new(""));
    }
    let mut report = batch;
    report.limit(args.max_results as usize);
    report.capture_index(base, args)?;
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
            String::new(),
        );
        if let Some(row) = self.rows.get_mut(before) {
            row.ipc = Some(IpcDestination {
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
                let outgoing = row.kind.ends_with("→ipc");
                let depth = row
                    .kind
                    .strip_suffix(if outgoing { "→ipc" } else { "←ipc" })?
                    .parse::<u64>()
                    .ok()?;
                if depth >= limit {
                    return None;
                }
                let edge = index
                    .edges
                    .iter()
                    .find(|edge| edge.frontend.location() == row.site)?;
                if outgoing {
                    let id = g.containing(&edge.backend.file, &edge.command, edge.backend.line)?;
                    let f = g.function(id);
                    return ((f.line, f.col) == (edge.backend.line, edge.backend.column))
                        .then_some((id, depth));
                }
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
    pub(crate) fn capture_index(&mut self, base: &Path, args: &Args) -> Result<()> {
        let radius = args.context as usize;
        let mut remaining = self.context_budget(args);
        if radius == 0 {
            return Ok(());
        }
        let mut wanted = std::collections::BTreeMap::<&str, Vec<usize>>::new();
        for row in self.rows.iter().filter(|r| {
            r.focused(args) && (r.is_indexed() || matches!(r.kind.as_str(), "def" | "ref"))
        }) {
            let Some((file, position)) = split_site(&row.site) else {
                continue;
            };
            let center = position
                .split(':')
                .next()
                .context("missing source row")?
                .parse::<usize>()?;
            let file = file.strip_prefix("[test] ").unwrap_or(file);
            if !row.is_indexed() && self.context.contains_key(file) {
                continue;
            }
            if !self
                .context
                .get(file)
                .is_some_and(|lines| lines.contains_key(&center))
            {
                wanted.entry(file).or_default().push(center);
            }
        }
        for (file, centers) in wanted {
            let message = format!("context unavailable: {file}");
            if self.errors.contains(&message) {
                continue;
            }
            let path = Path::new(file);
            let source = if path.is_absolute() {
                None
            } else {
                codegraph::source::read(base, &base.join(path)).ok()
            };
            let Some(source) = source else {
                self.errors.push(message);
                continue;
            };
            let lines = self.context.entry(file.into()).or_default();
            self.omitted_context_lines +=
                Self::collect_lines(lines, &source, centers, radius, &mut remaining);
        }
        Ok(())
    }
}

#[test]
fn missing_external_context_preserves_local_results() {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().canonicalize().unwrap();
    fs::write(base.join("lib.rs"), "fn local() {}").unwrap();
    let args = Args::parse_from(["codegraph", "refs", "local", "--context", "1"]);
    let mut report = Report::default();
    for site in ["/external/other.rs:1:1", "lib.rs:1:1"] {
        report.add(&args, "local", "ref", "local", site.into(), String::new());
    }
    report.capture_index(&base, &args).unwrap();
    assert_eq!(report.rows.len(), 2);
    assert_eq!(report.context["lib.rs"][&1], "fn local() {}");
    assert_eq!(report.errors.len(), 1);
}
