use codegraph_core::graph::Graph;
use std::collections::HashSet;
// A second caller is related evidence, not another step along the execution path.

fn guards(
    g: &Graph,
    id: codegraph_core::graph::Id,
    agent: bool,
    emit: &mut dyn FnMut(&str, &str, String, String),
) {
    if !agent {
        return;
    }
    let f = g.function(id);
    for c in f.calls.iter().filter(|c| c.context_manager).take(3) {
        emit(
            "guard?effectgraph",
            &f.label(),
            format!("{}:{}:{}", g.files[id.0].path.display(), c.line, c.col),
            format!("with {}", c.name),
        );
    }
}

pub fn flow(
    g: &Graph,
    agent: bool,
    depth: u64,
    emit: &mut dyn FnMut(&str, &str, String, String),
    mut flows: Vec<(codegraph_core::graph::Id, u64)>,
    seen: &HashSet<codegraph_core::graph::Id>,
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
        guards(g, id, agent, emit);
        let f = g.function(id);
        let site = format!("{}:{}:{}", g.files[id.0].path.display(), f.line, f.col);
        emit("flow?effectgraph", &f.label(), site, flow_steps(f, agent));
        if d == 0 || d >= depth || peers.len() >= 3 {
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
            guards(g, from, agent, emit);
            let mut detail = format!("also calls {}", f.label());
            if agent && let Some((caller, site)) = primary {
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
            emit(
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
                emit(
                    "peer-flow?effectgraph",
                    &other.label(),
                    format!(
                        "{}:{}:{}",
                        g.files[from.0].path.display(),
                        other.line,
                        other.col
                    ),
                    flow_steps(other, agent),
                );
            }
        }
    }
}

fn flow_steps(f: &codegraph_core::graph::Function, agent: bool) -> String {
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
