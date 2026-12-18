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
        let mut seen = HashSet::new();
        let mut queue = VecDeque::from_iter(starts.into_iter().filter(|(id, _)| seen.insert(*id)));
        while let Some((id, d)) = queue.pop_front() {
            let f = g.function(id);
            if f.test && !args.tests {
                continue;
            }
            if d == 0
                && let Some(order) = source_order(f)
            {
                self.add(
                    args,
                    target,
                    "source-order?effectgraph",
                    &f.label(),
                    format!("{}:{}:{}", g.files[id.0].path.display(), f.line, f.col),
                    order,
                );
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
    }
}

// Preserve repeated checks. A source position says nothing about which branch runs.
fn source_order(f: &codegraph::graph::Function) -> Option<String> {
    let mut calls: Vec<_> = f
        .calls
        .iter()
        .filter(|c| !c.callback && !c.render)
        .collect();
    if calls.len() < 3 {
        return None;
    }
    calls.sort_unstable_by_key(|c| (c.line, c.col));
    let mut steps = Vec::new();
    for (i, c) in calls.iter().enumerate() {
        if i >= 24 && i + 8 < calls.len() {
            if i == 24 {
                steps.push(format!("…(+{})", calls.len() - 32));
            }
            continue;
        }
        let mut name: String = c.name.chars().take(48).collect();
        if name.len() < c.name.len() {
            name.push('…');
        }
        steps.push(format!("{name}@{}", c.line));
    }
    Some(steps.join(" "))
}
