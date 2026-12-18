use super::*;
use codegraph::graph::Graph;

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
            (f.name == target || f.label() == target)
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
            for call in f.calls.iter().filter(|c| !c.callback) {
                if let Some(next) = call.to {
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
        // Summary rows must not displace the operations they describe.
        if let Some(id) = root {
            let f = g.function(id);
            if let Some(order) = source_order(f) {
                self.add(
                    args,
                    target,
                    "source-order?effectgraph",
                    &f.label(),
                    format!("{}:{}:{}", g.files[id.0].path.display(), f.line, f.col),
                    order,
                );
            }
        }
    }
}

// Preserve repeated checks. A source position says nothing about which branch runs.
fn source_order(f: &codegraph::graph::Function) -> Option<String> {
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
    Some(steps.join(" "))
}
