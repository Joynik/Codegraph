use super::*;
use std::collections::BTreeMap;

pub(super) type ContextLines = BTreeMap<String, BTreeMap<usize, String>>;
pub(super) fn zero(n: &usize) -> bool {
    *n == 0
}

impl Report {
    fn render(&self, args: &Args) -> Result<String> {
        codegraph_output::View {
            effect_detail: |path| {
                language(Path::new(path))
                    .is_some_and(|l| codegraph_languages::query(l).effect_detail)
            },
            rows: &self.rows,
            errors: &self.errors,
            corrections: &self.corrections,
            suggestions: &self.suggestions,
            context: &self.context,
            tests: &self.tests,
            omitted: self.omitted,
            omitted_context_lines: self.omitted_context_lines,
        }
        .render(args, self)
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
        let mut wanted = BTreeMap::new();
        for center in centers {
            for n in center.saturating_sub(radius).max(1)..=center.saturating_add(radius) {
                let distance = n.abs_diff(center);
                let best = wanted.entry(n).or_insert(distance);
                *best = (*best).min(distance);
            }
        }
        let mut candidates = Vec::new();
        let mut omitted = 0;
        let mut lines = source.lines();
        let mut previous = 0;
        for (n, distance) in wanted {
            let Some(line) = lines.nth(n - previous - 1) else {
                break;
            };
            previous = n;
            if output.contains_key(&n) {
                continue;
            }
            candidates.push((distance, n, line));
        }
        candidates.sort_unstable_by_key(|&(distance, n, _)| (distance, n));
        for (_, n, line) in candidates {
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
            && self.rows.iter().any(|r| r.ipc.is_some())
            && self.render(args)?.len() > cap
        {
            for row in &mut self.rows {
                if row.kind == "def" && row.symbol == row.target && row.site.contains(".rs:") {
                    row.detail.clear();
                }
            }
        }
        if cap != usize::MAX && self.render(args)?.len() > cap {
            // Compute priorities once. Move the requested rows into the preview and
            // return them to their slots without cloning strings or report metadata.
            let ranks = self.ranks(args.compact.then_some(args));
            let mut slots: Vec<_> = self.rows.drain(..).map(Some).collect();
            let count = largest_prefix(slots.len(), |n| {
                for (slot, rank) in slots.iter_mut().zip(&ranks) {
                    if *rank < n {
                        self.rows.extend(slot.take());
                    }
                }
                self.omitted += slots.len() - n;
                let fits = self.render(args)?.len() <= cap;
                self.omitted -= slots.len() - n;
                let mut rows = self.rows.drain(..);
                for slot in slots.iter_mut().filter(|s| s.is_none()) {
                    *slot = rows.next();
                }
                Ok(fits)
            })?;
            self.omitted += slots.len() - count;
            self.rows.extend(
                slots
                    .into_iter()
                    .zip(ranks)
                    .filter(|(_, rank)| *rank < count)
                    .filter_map(|(row, _)| row),
            );
        }
        let mut selected = self;
        let total = selected.rows.len() + selected.omitted;
        let lines = excerpts(&selected.rows, &source, args);
        let mut complete = dropped == 0 && selected.errors.is_empty() && selected.omitted == 0;
        let mut with_lines = |n: usize| {
            selected.context.clear();
            for (file, line, content) in lines.iter().take(n) {
                selected
                    .context
                    .entry((*file).into())
                    .or_default()
                    .insert(*line, (*content).to_owned());
            }
            selected.omitted_context_lines = dropped + lines.len() - n;
            selected.render(args)
        };
        let mut shown = lines.len();
        let mut rendered = with_lines(lines.len())?;
        if rendered.len() > cap {
            complete = false;
            let n = largest_prefix(lines.len(), |count| Ok(with_lines(count)?.len() <= cap))?;
            shown = n;
            rendered = with_lines(n)?;
            if rendered.len() > cap {
                rendered = if args.json {
                    json!({"status":"partial","rows":[],"truncated":true,"omitted":total,"error_count":selected.errors.len()}).to_string()+"\n"
                } else {
                    format!("budget exhausted; {} rows omitted\n", total)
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
            for error in selected.errors {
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
    rows: &[Row],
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
            let Some((key, file)) = source.get_key_value(path) else {
                continue;
            };
            for n in [center.saturating_sub(distance), center + distance] {
                if let Some(line) = file.get(&n)
                    && seen.insert((path, n))
                {
                    result.push((key.as_str(), n, line.as_str()));
                }
            }
        }
    }
    result
}

fn largest_prefix(mut high: usize, mut fits: impl FnMut(usize) -> Result<bool>) -> Result<usize> {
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

pub(super) use codegraph_output::flow_row;
#[test]
fn saved_ipc_rows_render_independently_of_initial_format() {
    use codegraph::bridges::{Edge, Site};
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
