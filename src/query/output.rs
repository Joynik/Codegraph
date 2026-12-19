use super::*;
use std::{collections::BTreeMap, fmt::Write};

pub(super) type ContextLines = BTreeMap<String, BTreeMap<usize, String>>;
pub(super) fn zero(n: &usize) -> bool {
    *n == 0
}

impl Report {
    fn render(&self, args: &Args) -> Result<String> {
        if args.json {
            #[derive(Serialize)]
            struct Response<'a> {
                status: &'static str,
                #[serde(flatten)]
                report: &'a Report,
            }
            let found = self.rows.iter().any(|r| r.kind != "none") || !self.tests.is_empty();
            let status = if !found && !self.errors.is_empty() {
                "error"
            } else if !self.errors.is_empty() || self.omitted > 0 || self.omitted_context_lines > 0
            {
                "partial"
            } else if found {
                "found"
            } else {
                "none"
            };
            return Ok(serde_json::to_string(&Response {
                status,
                report: self,
            })? + "\n");
        }
        let mut text = String::new();
        for (requested, actual) in &self.corrections {
            writeln!(text, "owner: {requested} → {actual}")?;
        }
        for (name, hints) in &self.suggestions {
            if args.agent
                && args.targets.len() == 1
                && let [hint] = hints.as_slice()
                && let Some((symbol, site)) = hint.split_once(' ')
                && symbol
                    .chars()
                    .all(|c| c.is_alphanumeric() || matches!(c, '_' | '.'))
                && let Some(mode) = args.mode.to_possible_value()
            {
                let effects = if args.effects { " --effects" } else { "" };
                writeln!(text, "try {} {symbol}{effects} ({site})", mode.get_name())?;
            } else {
                writeln!(text, "try {name}: {}", hints.join(" | "))?;
            }
        }
        let mut counts = std::collections::BTreeMap::new();
        for r in &self.rows {
            if let Some((path, _)) = split_site(&r.site) {
                *counts.entry(path).or_insert(0usize) += 1;
            }
        }
        let mut aliases = HashMap::new();
        for (path, n) in counts {
            if (n >= 3
                || (args.agent && (self.context.contains_key(path) || (args.effects && n >= 2))))
                && path.len() > 12
            {
                let alias = format!("@{}", aliases.len() + 1);
                writeln!(text, "{alias} {path}")?;
                aliases.insert(path, alias);
            }
        }
        if args.compact {
            compact(&mut text, &self.rows, &aliases, args.agent)?;
        } else {
            let mut rows = self.rows.iter().peekable();
            let mut last = "";
            while let Some(r) = rows.next() {
                if last != r.target {
                    writeln!(text, "{}", r.target)?;
                    last = &r.target;
                }
                let mut sites = r.site.clone();
                if (r.kind.contains('←') || r.kind.contains('→'))
                    && let Some((path, _)) = r
                        .site
                        .rsplit_once(':')
                        .and_then(|(s, _)| s.rsplit_once(':'))
                {
                    while let Some(next) = rows.peek() {
                        if next.target != r.target
                            || next.kind != r.kind
                            || next.symbol != r.symbol
                            || next.detail != r.detail
                        {
                            break;
                        }
                        let Some(tail) = next
                            .site
                            .strip_prefix(path)
                            .and_then(|s| s.strip_prefix(':'))
                        else {
                            break;
                        };
                        sites.push(',');
                        sites.push_str(tail);
                        rows.next();
                    }
                }
                if let Some((path, _)) = split_site(&r.site)
                    && let Some(alias) = aliases.get(path)
                {
                    sites.replace_range(..path.len(), alias);
                }
                let detail = if let Some(ipc) = &r.tauri {
                    format!(
                        "→ {} {} via {}",
                        ipc.command, ipc.definition, ipc.registration
                    )
                } else {
                    r.detail
                        .strip_prefix("calls ")
                        .map(|n| format!("→{n}"))
                        .unwrap_or_else(|| r.detail.clone())
                };
                writeln!(
                    text,
                    "{}",
                    format!("{} {} {} {}", r.kind, r.symbol, sites, detail).trim_end()
                )?;
            }
        }
        for (name, count) in &self.tests {
            writeln!(text, "{name}: {count} test sites (--tests)")?;
        }
        if self.omitted > 0 {
            writeln!(text, "+{} rows omitted; traversal incomplete", self.omitted)?;
        }
        for (path, lines) in &self.context {
            let label = aliases.get(path.as_str()).unwrap_or(path);
            writeln!(text, "[{label}]")?;
            if args.agent && (args.targets.len() > 1 || args.effects) {
                let mut sites = HashMap::<&str, Vec<usize>>::new();
                for (&n, line) in lines {
                    sites.entry(line).or_default().push(n);
                }
                for line in lines.values() {
                    if let Some(numbers) = sites.remove(line.as_str()) {
                        for (i, n) in numbers.iter().enumerate() {
                            if i > 0 {
                                text.push(',');
                            }
                            write!(text, "{n}")?;
                        }
                        writeln!(text, " {line}")?;
                    }
                }
            } else {
                for (n, line) in lines {
                    writeln!(text, "{n} {line}")?;
                }
            }
        }
        if self.omitted_context_lines > 0 {
            writeln!(
                text,
                "+{} context lines omitted",
                self.omitted_context_lines
            )?;
        }
        Ok(text)
    }

    pub(super) fn context_budget(&self, args: &Args) -> usize {
        let used: usize = self
            .context
            .values()
            .flat_map(|m| m.values())
            .map(String::len)
            .sum();
        args.max_tokens
            .map_or(8 << 20, |n| n as usize * 3)
            .saturating_sub(used)
    }
    // Count overlapping windows once and never copy a line that exceeds the budget.
    pub(super) fn collect_lines(
        output: &mut BTreeMap<usize, String>,
        source: &str,
        centers: Vec<usize>,
        radius: usize,
        remaining: &mut usize,
    ) -> usize {
        let mut wanted = std::collections::BTreeSet::new();
        for center in centers {
            wanted.extend(center.saturating_sub(radius).max(1)..=center.saturating_add(radius));
        }
        let mut omitted = 0;
        let mut lines = source.lines();
        let mut previous = 0;
        for n in wanted {
            let Some(line) = lines.nth(n - previous - 1) else {
                break;
            };
            previous = n;
            if output.contains_key(&n) {
                continue;
            }
            if let Some(left) = remaining.checked_sub(line.len()) {
                *remaining = left;
                output.insert(n, line.to_owned());
            } else {
                omitted += 1;
            }
        }
        omitted
    }
    // Capture the same buffers used to convert LSP coordinates, before workspace prefixes change.
    pub(crate) fn capture(&mut self, project: &Project, args: &Args) {
        let radius = args.context as usize;
        let mut remaining = self.context_budget(args);
        if radius == 0 {
            return;
        }
        let mut wanted = BTreeMap::<&str, Vec<usize>>::new();
        for row in self
            .rows
            .iter()
            .filter(|r| r.focused(args) && !r.is_indexed())
        {
            if let Some((file, n)) = source_site(row) {
                wanted.entry(file).or_default().push(n);
            }
        }
        for (file, centers) in wanted {
            let Ok(uri) = uri_of(&project.root.join(file)) else {
                continue;
            };
            let disk;
            let buffer = if let Some(buffer) = project.files.get(&uri) {
                buffer
            } else if let Ok(text) =
                codegraph::source::read(&project.root, &project.root.join(file))
            {
                disk = text;
                &disk
            } else {
                self.errors.push(format!("context unavailable: {file}"));
                continue;
            };
            let output = self.context.entry(file.into()).or_default();
            self.omitted_context_lines +=
                Self::collect_lines(output, buffer, centers, radius, &mut remaining);
        }
    }

    pub(crate) fn print(mut self, args: &Args, entry: Option<&mut journal::Entry>) -> Result<bool> {
        let source = std::mem::take(&mut self.context);
        let cap = args.max_tokens.map_or(usize::MAX, |n| n as usize * 3);
        // Prefer whole relationships over excerpts. Keep balanced coverage across roots.
        // Reserve space for the omission notice before choosing rows. Otherwise
        // even one extra byte for the notice could discard every selected row.
        let dropped = self.omitted_context_lines;
        self.omitted_context_lines += if args.focus.is_some() {
            excerpts(&self.rows, &source, args).len()
        } else {
            source.values().map(BTreeMap::len).sum()
        };
        // Preserve effect sites before spending a tight text budget on a
        // signature already identified by the command and its definition.
        if args.effects
            && !args.compact
            && !args.json
            && cap != usize::MAX
            && self.rows.iter().any(|r| r.tauri.is_some())
            && self.render(args)?.len() > cap
        {
            for row in &mut self.rows {
                if row.kind == "def" && row.symbol == row.target && row.site.contains(".rs:") {
                    row.detail.clear();
                }
            }
        }
        let mut selected = self.clone();
        if selected.render(args)?.len() > cap {
            let count = largest_prefix(self.rows.len(), |n| {
                let mut candidate = self.clone();
                candidate.select(n, args.compact.then_some(args));
                Ok(candidate.render(args)?.len() <= cap)
            })?;
            selected.select(count, args.compact.then_some(args));
        }
        let lines = excerpts(&selected.rows, &source, args);
        let with_lines = |n: usize| {
            let mut report = selected.clone();
            for (file, line, content) in lines.iter().take(n) {
                report
                    .context
                    .entry((*file).into())
                    .or_default()
                    .insert(*line, (*content).to_owned());
            }
            report.omitted_context_lines = dropped + lines.len() - n;
            report.render(args)
        };
        let mut shown = lines.len();
        let mut rendered = with_lines(lines.len())?;
        let mut complete = dropped == 0 && selected.errors.is_empty() && selected.omitted == 0;
        if rendered.len() > cap {
            complete = false;
            let n = largest_prefix(lines.len(), |count| Ok(with_lines(count)?.len() <= cap))?;
            shown = n;
            rendered = with_lines(n)?;
            if rendered.len() > cap {
                rendered = if args.json {
                    json!({"status":"partial","rows":[],"truncated":true,"omitted":self.rows.len()+self.omitted,"error_count":self.errors.len()}).to_string()+"\n"
                } else {
                    format!(
                        "budget exhausted; {} rows omitted\n",
                        self.rows.len() + self.omitted
                    )
                };
            }
        }
        if let Some(e) = entry {
            let hits = selected.rows.iter().filter(|r| r.kind != "none").count();
            let test_sites: usize = selected.tests.values().sum();
            let has_matches = hits > 0 || test_sites > 0;
            let lost = dropped + lines.len() - shown;
            let (assessment, reason) = if !selected.errors.is_empty() {
                (
                    if has_matches { "partial" } else { "failed" },
                    if !selected.suggestions.is_empty() {
                        "lookup_needs_review"
                    } else {
                        "query_error"
                    },
                )
            } else if !complete || lost > 0 {
                ("partial", "output_limit")
            } else if !has_matches {
                ("empty", "no_matches")
            } else if selected.rows.iter().any(|r| r.kind == "none") {
                ("partial", "missing_targets")
            } else {
                ("answered", "results_returned")
            };
            e.data["assessment"] = json!(assessment);
            e.data["reason"] = json!(reason);
            e.data["result_rows"] = json!(hits);
            e.data["test_sites"] = json!(test_sites);
            e.data["omitted_rows"] = json!(selected.omitted);
            e.data["omitted_context_lines"] = json!(lost);
            e.data["error_count"] = json!(selected.errors.len());
            e.response(&rendered);
        }
        print!("{rendered}");
        if !args.json {
            for error in self.errors {
                eprintln!("{error}")
            }
        }
        Ok(complete)
    }
}
fn source_site(row: &Row) -> Option<(&str, usize)> {
    let (path, n) = split_site(&row.site)?;
    Some((
        path.strip_prefix("[test] ").unwrap_or(path),
        n.parse().ok()?,
    ))
}

// Rank matching lines first, then neighbors by distance. Merge overlapping windows.
fn excerpts<'a>(
    rows: &'a [Row],
    source: &'a ContextLines,
    args: &Args,
) -> Vec<(&'a str, usize, &'a str)> {
    let mut seen = HashSet::new();
    let mut result = Vec::new();
    for distance in 0..=args.context as usize {
        for (path, center) in rows
            .iter()
            .filter(|r| r.focused(args))
            .filter_map(source_site)
        {
            let Some(file) = source.get(path) else {
                continue;
            };
            for n in [center.saturating_sub(distance), center + distance] {
                if let Some(line) = file.get(&n)
                    && seen.insert((path, n))
                {
                    result.push((path, n, line.as_str()));
                }
            }
        }
    }
    result
}

fn largest_prefix(mut high: usize, fits: impl Fn(usize) -> Result<bool>) -> Result<usize> {
    let mut low = 0;
    while low < high {
        let mid = low + (high - low).div_ceil(2);
        if fits(mid)? {
            low = mid
        } else {
            high = mid - 1
        }
    }
    Ok(low)
}

fn edge_detail(r: &Row) -> (&str, &str) {
    [" shared", " recursive", " depth-limit"]
        .into_iter()
        .zip(["*", "↻", "!"])
        .find_map(|(suffix, mark)| r.detail.strip_suffix(suffix).map(|d| (d, mark)))
        .unwrap_or((&r.detail, ""))
}

pub(super) fn flow_row(kind: &str) -> bool {
    matches!(
        kind,
        "guard?effectgraph" | "flow?effectgraph" | "peer-flow?effectgraph" | "shared?effectgraph"
    )
}

// Depth and traversal marks belong to each route. A shared edge must still
// match the parent, symbol, source position, direction and evidence origin.
fn edge_key(r: &Row) -> (&str, &str, &str, &str, Option<&IpcDestination>) {
    let kind = r.kind.trim_start_matches(|c: char| c.is_ascii_digit());
    let detail = if flow_row(kind) {
        r.detail.as_str()
    } else if kind.ends_with("?effectgraph") && r.detail.starts_with("depth=") {
        ""
    } else {
        edge_detail(r).0
    };
    (kind, &r.site, &r.symbol, detail, r.tauri.as_ref())
}

// Preserve each coordinate and its traversal marker. Group by actual source
// path, direction and parent so identical names in other files stay separate.
fn compact(
    text: &mut String,
    rows: &[Row],
    aliases: &HashMap<&str, String>,
    agent: bool,
) -> std::fmt::Result {
    let mut shared = HashMap::new();
    if agent && rows.first().map(|r| &r.target) != rows.last().map(|r| &r.target) {
        for r in rows {
            if r.kind.contains(['←', '→'])
                || r.kind.ends_with("ipc")
                || flow_row(&r.kind)
                || (r.kind.ends_with("?effectgraph") && r.detail.starts_with("depth="))
            {
                let entry = shared.entry(edge_key(r)).or_insert((&r.target, false, 0));
                entry.1 |= entry.0 != &r.target;
            }
        }
    }
    let mut next_id = 1;
    for batch in rows.chunk_by(|a, b| a.target == b.target) {
        let target = &batch[0].target;
        writeln!(text, "{target}")?;
        let owner = target.rsplit_once('.').map(|(prefix, _)| prefix);
        let mut names = HashMap::new();
        for name in batch.iter().flat_map(|r| [&r.symbol, &r.target]) {
            let leaf = name.rsplit('.').next().unwrap_or(name);
            names
                .entry(leaf)
                .and_modify(|unique| {
                    if *unique != Some(name.as_str()) {
                        *unique = None;
                    }
                })
                .or_insert(Some(name.as_str()));
        }
        let shorten = |name: &str| {
            if let Some((prefix, leaf)) = name.rsplit_once('.')
                && owner == Some(prefix)
                && names.get(leaf) == Some(&Some(name))
            {
                return names.get_key_value(leaf).map(|(key, _)| *key);
            }
            None
        };
        #[derive(PartialEq)]
        enum Entry<'a> {
            Symbol(&'a str),
            Effect(&'a str),
        }
        let mut groups: Vec<(String, Vec<(Entry<'_>, String)>)> = Vec::new();
        let mut positions = HashMap::new();
        let definition = batch.iter().find(|r| r.kind == "def");
        let mut summaries = Vec::new();
        for r in batch {
            if agent
                && matches!(
                    r.kind.as_str(),
                    "source-order?effectgraph" | "stages?effectgraph"
                )
                && definition.is_some_and(|d| {
                    d.site == r.site && (r.symbol == *target || d.symbol == r.symbol)
                })
            {
                summaries.push(r);
                continue;
            }
            let Some((path, _)) = split_site(&r.site) else {
                writeln!(text, "{}", r.kind)?;
                continue;
            };
            let file = aliases.get(path).map_or(path, String::as_str);
            let coords = &r.site[path.len() + 1..];
            let mut kind = r
                .kind
                .replace("?effectgraph", "?")
                .replace("lspgraph", "l")
                .replace("graph", "g");
            if kind.ends_with(['←', '→']) {
                kind.push('l');
            }
            if let Some(ipc) = &r.tauri {
                let command = if ipc.command == *target {
                    String::new()
                } else {
                    format!("{} ", ipc.command)
                };
                groups.push((
                    format!(
                        "{kind} {} {file}:{coords} → {command}{} via {}",
                        r.symbol, ipc.definition, ipc.registration
                    ),
                    Vec::new(),
                ));
                continue;
            }
            if flow_row(&r.kind) {
                if !shared.is_empty()
                    && let Some((_, true, id)) = shared.get_mut(&edge_key(r))
                {
                    if *id != 0 {
                        groups.push((format!("{kind} #{id}"), Vec::new()));
                        continue;
                    }
                    *id = next_id;
                    next_id += 1;
                    write!(kind, " #{id}")?;
                }
                groups.push((
                    format!(
                        "{kind} {file}:{} {} {}",
                        coords.split(':').next().unwrap_or(coords),
                        r.symbol,
                        r.detail
                    ),
                    Vec::new(),
                ));
                continue;
            }
            if r.kind == "def" {
                writeln!(text, "def {file}:{coords}")?;
                continue;
            }
            if !shared.is_empty()
                && let Some((_, true, id)) = shared.get_mut(&edge_key(r))
            {
                let (relation, mark) = edge_detail(r);
                let header = if *id == 0 {
                    *id = next_id;
                    next_id += 1;
                    let parent = r.tauri.as_ref().map_or(relation, |t| &t.command);
                    format!("{kind} #{id} {parent} {file} {} {coords}{mark}", r.symbol)
                } else if r.kind.ends_with("?effectgraph") {
                    format!("{kind} {relation} #{id}")
                } else {
                    format!("{kind} #{id}{mark}")
                };
                groups.push((header, Vec::new()));
                continue;
            }
            if r.kind.ends_with("ipc") {
                let k = format!(
                    "{kind} {}",
                    r.tauri.as_ref().map_or(&r.detail, |t| &t.command)
                );
                groups.push((
                    k,
                    vec![(Entry::Symbol(&r.symbol), format!("{file}:{coords}"))],
                ));
                continue;
            }
            let (detail, mark) = edge_detail(r);
            let parent = detail
                .strip_prefix("calls ")
                .or_else(|| detail.strip_prefix("from "));
            let relation = match parent {
                Some(p)
                    if (kind.starts_with("1←") || kind.starts_with("1→"))
                        && (p == target || target.rsplit('.').next() == Some(p)) =>
                {
                    ""
                }
                Some(p) => shorten(p).unwrap_or(p),
                None if matches!(r.kind.as_str(), "ref" | "impl?") => "",
                None => detail,
            };
            let (header, entry) = if agent
                && r.detail.starts_with("depth=")
                && let Some(op) = r.kind.strip_suffix("?effectgraph")
                && language(Path::new(path)) == Some("python")
            {
                (
                    format!("{} {file} {}", r.detail, r.symbol),
                    Entry::Effect(op),
                )
            } else {
                let header = if relation.is_empty() {
                    format!("{kind} {file}")
                } else {
                    format!("{kind} {relation} {file}")
                };
                (header, Entry::Symbol(&r.symbol))
            };
            let idx = *positions.entry(header.clone()).or_insert_with(|| {
                groups.push((header, Vec::new()));
                groups.len() - 1
            });
            let entries = &mut groups[idx].1;
            if let Some((_, sites)) = entries.iter_mut().find(|(name, _)| *name == entry) {
                write!(sites, ",{coords}{mark}")?;
            } else {
                entries.push((entry, format!("{coords}{mark}")));
            }
        }
        for (header, entries) in groups {
            write!(text, "{header}")?;
            for (index, (name, sites)) in entries.into_iter().enumerate() {
                let name = match name {
                    Entry::Effect(op) => {
                        write!(text, " {op}?{sites}")?;
                        continue;
                    }
                    Entry::Symbol(name) => name,
                };
                if index > 0 {
                    text.push_str(" |");
                }
                if !name.is_empty() {
                    write!(text, " {}", shorten(name).unwrap_or(name))?;
                }
                write!(text, " {sites}")?;
            }
            writeln!(text)?;
        }
        for row in summaries {
            writeln!(
                text,
                "{} {}",
                row.kind.trim_end_matches("effectgraph"),
                row.detail
            )?;
        }
    }
    Ok(())
}

#[test]
fn saved_ipc_rows_render_independently_of_initial_format() {
    use codegraph::tauri::{Edge, Site};
    let site = |s: &str| Site {
        file: s.into(),
        line: 1,
        column: 1,
        utf16_offset: 0,
    };
    let edge = Edge {
        frontend: site("ui.ts"),
        caller: "load".into(),
        command: "fetch".into(),
        backend: site("lib.rs"),
        registration: site("main.rs"),
    };
    let mut report = Report::default();
    let mut args = Args::parse_from(["codegraph", "impact", "fetch", "--compact"]);
    report.edge(&args, "fetch", "1←ipc", &edge);
    let saved: Report = serde_json::from_slice(&serde_json::to_vec(&report).unwrap()).unwrap();
    args.compact = false;
    assert!(
        saved
            .render(&args)
            .unwrap()
            .contains("lib.rs:1:1 via main.rs:1:1")
    );
    args.json = true;
    let json: Value = serde_json::from_str(&saved.render(&args).unwrap()).unwrap();
    assert_eq!(json["rows"][0]["tauri"]["command"], "fetch");
}

impl Report {
    pub(crate) fn evidence(&mut self, base: &Path, args: &Args) -> Result<()> {
        let mut files = BTreeMap::<&str, Vec<_>>::new();
        for row in self
            .rows
            .iter()
            .filter(|r| r.focused(args) && !r.kind.ends_with("?effectgraph"))
        {
            let Some((path, line)) = source_site(row) else {
                continue;
            };
            let Ok(col) = row.site.rsplit(':').next().unwrap_or("").parse::<usize>() else {
                continue;
            };
            files
                .entry(path)
                .or_default()
                .push((line, col, row.kind == "def"));
        }
        for (file, sites) in files {
            let path = base.join(file);
            if !path.starts_with(base)
                || path.canonicalize().ok().as_ref() != Some(&path)
                || language(&path).is_none()
            {
                continue;
            }
            let text = codegraph::source::read(base, &path)?;
            let evidence = codegraph::evidence(&path, &text, &sites)?;
            for ((line, _, _), piece) in sites.into_iter().zip(evidence) {
                if let Some(piece) = piece {
                    let lines = self.context.entry(file.into()).or_default();
                    lines
                        .entry(line)
                        .and_modify(|s| {
                            if !s.contains(&piece) && s.len() + piece.len() < 512 {
                                s.push_str(" | ");
                                s.push_str(&piece);
                            }
                        })
                        .or_insert(piece);
                }
            }
        }
        Ok(())
    }
}

#[test]
fn context_budget_counts_overlaps_once_and_skips_oversized_lines() {
    let mut lines = BTreeMap::new();
    let mut remaining = 4;
    let dropped = Report::collect_lines(
        &mut lines,
        "α\n0123456789\nβ",
        vec![1, 2, 3],
        1,
        &mut remaining,
    );
    assert_eq!(dropped, 1);
    assert_eq!(remaining, 0);
    assert_eq!(lines, BTreeMap::from([(1, "α".into()), (3, "β".into())]));
}

#[test]
fn compact_live_and_indexed_edges_use_the_same_layout() {
    let args = Args::parse_from(["cg", "impact", "Store.save", "--compact"]);
    for (kind, marker) in [("1←", "l"), ("1←lspgraph", "l"), ("1←graph", "g")] {
        let mut report = Report::default();
        report.add(
            &args,
            "Store.save",
            kind,
            "Store.run",
            "lib.rs:3:4".into(),
            "calls Store.save shared".into(),
        );
        assert_eq!(
            report.render(&args).unwrap(),
            format!("Store.save\n1←{marker} lib.rs run 3:4*\n")
        );
    }
}

#[test]
fn json_status_separates_missing_evidence_from_empty_answers() {
    let args = Args::parse_from(["cg", "refs", "name", "--json"]);
    let status = |r: &Report| {
        serde_json::from_str::<Value>(&r.render(&args).unwrap()).unwrap()["status"].clone()
    };
    let mut report = Report::default();
    assert_eq!(status(&report), "none");
    report.errors.push("unavailable".to_string());
    assert_eq!(status(&report), "error");
    report.add(
        &args,
        "name",
        "ref",
        "",
        "file.py:1:1".into(),
        String::new(),
    );
    assert_eq!(status(&report), "partial");
    report.errors.clear();
    assert_eq!(status(&report), "found");
    report.omitted = 1;
    assert_eq!(status(&report), "partial");
}
