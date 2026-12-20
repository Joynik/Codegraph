use super::*;
use codegraph::graph::Graph;
use codegraph::graph::MatchesTarget;

impl Report {
    pub(crate) fn effects(
        &mut self,
        g: &Graph,
        base: &Path,
        ws: &workspace::Workspace,
        target: &str,
        args: &Args,
    ) {
        let mut matches = g.definitions().filter(|(id, f)| {
            let path = &g.files[id.0].path;
            f.matches_target(path, target)
                && language(path) == Some(ws.1.as_str())
                && base.join(path).starts_with(&ws.0)
        });
        let Some((start, _)) = matches.next().filter(|_| matches.next().is_none()) else {
            self.errors.push(format!(
                "{target}: effects require a unique indexed definition"
            ));
            return;
        };
        self.effect_paths(g, target, args, vec![(start, 0)]);
    }
    pub(super) fn effect_paths(
        &mut self,
        g: &Graph,
        target: &str,
        args: &Args,
        starts: Vec<(codegraph::graph::Id, u64)>,
    ) {
        let mut root = None;
        let mut flows = std::collections::BTreeMap::<_, Vec<_>>::new();
        let mut seen = HashSet::new();
        let mut queue = VecDeque::from_iter(starts.into_iter().filter(|(id, _)| seen.insert(*id)));
        while let Some((id, d)) = queue.pop_front() {
            let f = g.function(id);
            if f.test && !args.tests {
                continue;
            }
            if d == 0 {
                root = Some(id);
            }
            if let Some(lang) = language(&g.files[id.0].path)
                && codegraph_languages::query(lang).effect_detail
                && (!f.flow.is_empty()
                    || (args.agent && f.calls.iter().any(|c| c.file_mode.is_some())))
            {
                flows.entry(lang).or_default().push((id, d));
            }
            for call in f.calls.iter().filter(|c| !c.callback) {
                if let Some(next) = args.destination(call) {
                    if d < args.depth && seen.insert(next) {
                        queue.push_back((next, d + 1));
                    }
                } else if let Some(effect) = call.effect {
                    let name = format!("{effect:?}").to_ascii_lowercase();
                    self.add(
                        args,
                        target,
                        &format!("{name}?effectgraph"),
                        &f.label(),
                        format!(
                            "{}:{}:{}",
                            g.files[id.0].path.display(),
                            call.line,
                            call.col
                        ),
                        format!("depth={d}"),
                    );
                }
            }
        }
        for (lang, flows) in flows {
            let Some(render) = codegraph::graph::flow(lang) else {
                continue;
            };
            render(
                g,
                args.agent,
                args.depth,
                &mut |k, s, site, d| self.add(args, target, k, s, site, d),
                flows,
                &seen,
            );
        }
        // Summary rows must not displace the operations they describe.
        if let Some(id) = root {
            let f = g.function(id);
            if let Some((order, stages)) = source_order(f) {
                let site = format!("{}:{}:{}", g.files[id.0].path.display(), f.line, f.col);
                self.add(
                    args,
                    target,
                    "source-order?effectgraph",
                    &f.label(),
                    site.clone(),
                    order,
                );
                if !stages.is_empty() {
                    self.add(args, target, "stages?effectgraph", &f.label(), site, stages);
                }
            }
        }
    }
}

// Preserve repeated checks. A source position says nothing about which branch runs.
fn source_order(f: &codegraph::graph::Function) -> Option<(String, String)> {
    const HEAD: usize = 24;
    const KEEP: usize = HEAD + 8;
    let direct = || f.calls.iter().filter(|c| !c.callback && !c.render);
    let mut calls = Vec::with_capacity(KEEP + 1);
    let mut count = 0usize;
    // Most call sites already follow source order. Nested calls can invert it.
    if direct()
        .inspect(|_| count += 1)
        .is_sorted_by_key(|c| (c.line, c.col))
    {
        calls.extend(direct().take(HEAD));
        let tail = count.saturating_sub(HEAD).min(KEEP - HEAD);
        calls.extend(direct().rev().take(tail));
        calls[count.min(HEAD)..].reverse();
    } else {
        count = 0;
        for c in direct() {
            count += 1;
            let pos = calls.partition_point(|prev: &&codegraph::graph::Call| {
                (prev.line, prev.col) <= (c.line, c.col)
            });
            calls.insert(pos, c);
            // The middle position cannot be among either extreme after any later insert.
            if calls.len() > KEEP {
                calls.remove(HEAD);
            }
        }
    }
    if count < 3 {
        return None;
    }
    let stages = classify(&calls);
    let mut steps = Vec::with_capacity(calls.len() + 1);
    for (i, c) in calls.into_iter().enumerate() {
        if count > KEEP && i == HEAD {
            steps.push(format!("…(+{})", count - KEEP));
        }
        let operation = c.operation.as_deref().unwrap_or(&c.name);
        let mut name: String = operation.chars().take(48).collect();
        if name.len() < operation.len() {
            name.push('…');
        }
        steps.push(format!("{name}@{}", c.line));
    }
    Some((steps.join(" "), stages))
}

// Candidate roles for the displayed sites only. A name cannot prove persistence.
fn classify(calls: &[&codegraph::graph::Call]) -> String {
    use codegraph::graph::Effect;
    let mut groups = [
        ("checks", Vec::new()),
        ("mutations", Vec::new()),
        ("writes", Vec::new()),
        ("errors", Vec::new()),
    ];
    for c in calls {
        let name = c.name.as_str();
        let category = if matches!(c.effect, Some(Effect::Write | Effect::Delete))
            || name.ends_with("_write")
        {
            2
        } else if matches!(name, "Err" | "ok_or" | "ok_or_else" | "map_err") {
            3
        } else if matches!(c.effect, Some(Effect::State))
            || matches!(
                name,
                "remove" | "insert" | "update" | "replace" | "push" | "clear" | "set"
            )
        {
            1
        } else if c.operation.as_deref().is_some_and(|s| s.starts_with("if "))
            || matches!(
                name.split('_').next(),
                Some("check" | "verify" | "validate" | "ensure")
            )
        {
            0
        } else {
            continue;
        };
        let lines = &mut groups[category].1;
        if lines.last() != Some(&c.line) {
            lines.push(c.line);
        }
    }
    let parts: Vec<_> = groups
        .into_iter()
        .filter(|(_, lines)| !lines.is_empty())
        .map(|(role, lines)| {
            let sites = lines
                .iter()
                .map(usize::to_string)
                .collect::<Vec<_>>()
                .join(",");
            format!("{role}@{sites}")
        })
        .collect();
    if parts.len() < 2 {
        String::new()
    } else {
        parts.join(" ")
    }
}
