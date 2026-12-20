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
        let mut flows = Vec::new();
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
            if language(&g.files[id.0].path) == Some("python")
                && (!f.flow.is_empty()
                    || (args.agent && f.calls.iter().any(|c| c.file_mode.is_some())))
            {
                flows.push((id, d));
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
        if !flows.is_empty() {
            self.python_flow(g, target, args, flows, &seen);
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

// A second caller is related evidence, not another step along the execution path.
impl Report {
    fn python_guards(&mut self, g: &Graph, id: codegraph::graph::Id, target: &str, args: &Args) {
        if !args.agent {
            return;
        }
        let f = g.function(id);
        for c in f.calls.iter().filter(|c| c.context_manager).take(3) {
            self.add(
                args,
                target,
                "guard?effectgraph",
                &f.label(),
                format!("{}:{}:{}", g.files[id.0].path.display(), c.line, c.col),
                format!("with {}", c.name),
            );
        }
    }

    fn python_flow(
        &mut self,
        g: &Graph,
        target: &str,
        args: &Args,
        mut flows: Vec<(codegraph::graph::Id, u64)>,
        seen: &HashSet<codegraph::graph::Id>,
    ) {
        flows.sort_by_cached_key(|&(id, d)| {
            let f = g.function(id);
            let has = |kind: &str| f.flow.iter().any(|m| m.role.as_ref() == kind);
            let critical = has("finally")
                || has("with")
                || has("if→return None")
                || (has("except") && (has("yield") || f.calls.iter().any(|c| c.effect.is_some())));
            let validation = has("if→raise") && has("if→return");
            (d != 0, !critical, !validation, d)
        });
        let mut peers = HashSet::new();
        for (id, d) in flows.into_iter().take(8) {
            self.python_guards(g, id, target, args);
            let f = g.function(id);
            let site = format!("{}:{}:{}", g.files[id.0].path.display(), f.line, f.col);
            self.add(
                args,
                target,
                "flow?effectgraph",
                &f.label(),
                site,
                flow_steps(f, args.agent),
            );
            if d == 0 || d >= args.depth || peers.len() >= 3 {
                continue;
            }
            // Avoid utility hubs with many unrelated callers.
            let callers: Vec<_> = g
                .incoming(id)
                .filter(|(from, _)| !g.function(*from).test)
                .take(3)
                .collect();
            if callers.len() > 2 {
                continue;
            }
            let primary = callers
                .iter()
                .find(|(caller, site)| seen.contains(caller) && !site.callback)
                .copied();
            for (from, call) in callers {
                if peers.len() >= 3 || seen.contains(&from) || !peers.insert(from) {
                    continue;
                }
                let other = g.function(from);
                self.python_guards(g, from, target, args);
                let mut detail = format!("also calls {}", f.label());
                if args.agent
                    && let Some((caller, site)) = primary
                {
                    let label = g.function(caller).label();
                    if caller.0 == from.0 {
                        detail.push_str(&format!(" ← {label}:{}", site.line));
                    } else {
                        detail.push_str(&format!(
                            " ← {label} {}:{}",
                            g.files[caller.0].path.display(),
                            site.line
                        ));
                    }
                }
                self.add(
                    args,
                    target,
                    "shared?effectgraph",
                    &other.label(),
                    format!(
                        "{}:{}:{}",
                        g.files[from.0].path.display(),
                        call.line,
                        call.col
                    ),
                    detail,
                );
                if other
                    .flow
                    .iter()
                    .any(|m| matches!(&*m.role, "with" | "finally"))
                {
                    self.add(
                        args,
                        target,
                        "peer-flow?effectgraph",
                        &other.label(),
                        format!(
                            "{}:{}:{}",
                            g.files[from.0].path.display(),
                            other.line,
                            other.col
                        ),
                        flow_steps(other, args.agent),
                    );
                }
            }
        }
    }
}

fn flow_steps(f: &codegraph::graph::Function, agent: bool) -> String {
    // Prefer control boundaries and mutations over ordinary calls in long functions.
    let marks = f.flow.iter().map(|m| {
        let priority = if m.role.as_ref() == "if→continue" {
            1
        } else {
            0
        };
        (
            priority,
            m.line,
            m.end,
            m.role.as_ref(),
            m.condition.as_deref(),
            None,
        )
    });
    let last_context = f.flow.iter().rev().find(|m| m.role.as_ref() == "with");
    let calls = f.calls.iter().filter(|c| !c.callback).filter_map(|c| {
        let priority = if (agent && c.file_mode.is_some())
            || (c.to.is_some() && last_context.is_some_and(|m| (m.line..=m.end).contains(&c.line)))
            || c.effect.is_some()
            || matches!(
                c.name.as_str(),
                "reversed" | "mkdir" | "chmod" | "flock" | "unlink" | "rmdir" | "replace" | "fsync"
            ) {
            0
        } else if c.name == "append" || c.to.is_some() {
            2
        } else {
            return None;
        };
        Some((
            priority,
            c.line,
            c.line,
            c.operation.as_deref().unwrap_or(&c.name),
            None,
            c.file_mode.filter(|_| agent),
        ))
    });
    let mut steps = Vec::with_capacity(17);
    let mut skipped = 0;
    for step in marks.chain(calls) {
        steps.push(step);
        if steps.len() > 16 {
            // Drop the earliest low-priority step, never the final checks by default.
            let mut drop = 0;
            for i in 1..steps.len() {
                if steps[i].0 > steps[drop].0 {
                    drop = i;
                }
            }
            steps.remove(drop);
            skipped += 1;
        }
    }
    steps.sort_by_key(|s| s.1);
    let guards = || steps.iter().filter(|s| s.4.is_some()).map(|s| s.1);
    let first = guards().next();
    let last = guards().next_back();
    // Keep one extra path boundary when ordinary guards surround it.
    let boundary = steps.iter().find_map(|step| {
        if Some(step.1) == first || Some(step.1) == last {
            return None;
        }
        let condition = step.4?;
        [
            ".is_relative_to(",
            ".relative_to(",
            ".samefile(",
            ".is_absolute(",
            ".is_symlink(",
        ]
        .iter()
        .any(|name| condition.contains(name))
        .then_some(step.1)
    });
    let mut parts = Vec::<String>::new();
    let mut previous = None;
    for (_, line, end, name, guard, mode) in steps {
        let check = guard.filter(|_| {
            agent && (Some(line) == first || Some(line) == last || Some(line) == boundary)
        });
        // Keep guarded steps separate. Only consecutive identical names share a range list.
        if agent
            && mode.is_none()
            && check.is_none()
            && previous == Some(name)
            && let Some(last) = parts.last_mut()
        {
            last.push_str(&format!(",{line}"));
            if line != end {
                last.push_str(&format!("-{end}"));
            }
            continue;
        }
        previous = (mode.is_none() && check.is_none()).then_some(name);
        let mut token = format!("{}@{line}", name.chars().take(48).collect::<String>());
        if line != end {
            token.push_str(&format!("-{end}"));
        }
        if let Some(bits) = mode {
            token.push_str(&format!("(0o{bits:03o})"));
        }
        if let Some(check) = check {
            token.push_str(&format!(" [{check}]"));
        }
        parts.push(token);
    }
    if skipped > 0 {
        parts.push(format!("…(+{skipped})"));
    }
    parts.join(" ")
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
