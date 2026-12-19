//! Possible nodes created by scripts stay out of static document queries.
use super::*;

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Creation {
    pub node: Element,
    pub host: Option<String>,
    pub actions: Vec<Query>,
}
pub(super) fn create(m: &mut Module, at: Pos, tag: String) {
    if data(m).creations.len() >= 512 {
        m.flag(crate::graph::AnalysisIssue::FragmentLimit);
        return;
    }
    data(m).creations.push(Creation {
        node: Element {
            order: Default::default(),
            tag: tag.into(),
            tokens: vec![],
            parent: None,
            at,
        },
        host: None,
        actions: vec![],
    })
}
pub(super) fn capture(m: &mut Module, at: Pos, body: &str) {
    if !body.contains('<') && !body.contains("&lt;") {
        return;
    }
    if body.len() > 65536 {
        m.flag(crate::graph::AnalysisIssue::FragmentLimit);
        return;
    }
    let decoded;
    let markup = if body.contains('&') {
        decoded = body
            .replace("&lt;", "<")
            .replace("&gt;", ">")
            .replace("&quot;", "\"")
            .replace("&#39;", "'")
            .replace("&amp;", "&");
        decoded.as_str()
    } else {
        body
    };
    let before = data(m).creations.len();
    fragment(m, at, String::new(), markup);
    let facts: Vec<_> = data(m)
        .creations
        .drain(before..)
        .map(|mut v| {
            if let Some(k) = &mut v.node.parent {
                *k -= before;
            }
            v.node
        })
        .collect();
    if !facts.is_empty() {
        data(m).fragments.push(Fragment { origin: at, facts });
    }
}
pub(super) fn fragment(m: &mut Module, at: Pos, host: String, markup: &str) {
    if !markup.contains('<') {
        return;
    }
    let Ok(Some(tree)) = parse(Path::new("fragment.html"), markup) else {
        m.flag(crate::graph::AnalysisIssue::Embedded);
        return;
    };
    let mut stack: Vec<(usize, usize)> = vec![];
    walk(tree.root_node(), |n| {
        if !matches!(n.kind(), "start_tag" | "self_closing_tag") {
            return;
        }
        let Some(tag) = n.named_child(0) else { return };
        let name = raw(markup, tag).to_ascii_lowercase();
        if matches!(name.as_str(), "script" | "style") {
            return;
        }
        while stack.last().is_some_and(|(end, _)| *end <= n.start_byte()) {
            stack.pop();
        }
        let before = data(m).creations.len();
        create(m, at, name);
        let Some(v) = data(m).creations.get_mut(before) else {
            return;
        };
        v.host = Some(host.clone());
        v.node.parent = stack.last().map(|p| p.1);
        stack.push((n.parent().map_or(n.end_byte(), |p| p.end_byte()), before));
        let mut c = n.walk();
        for a in n.named_children(&mut c).filter(|a| a.kind() == "attribute") {
            if let Some(key) = a.named_child(0) {
                let val = a
                    .named_child(1)
                    .map_or("", |t| raw(markup, t).trim_matches(['\'', '"']));
                set(&mut v.node, raw(markup, key), val);
            }
        }
    });
}
pub(super) fn set(node: &mut Element, key: &str, val: &str) {
    node.tokens.retain(|v| {
        !(v.split_once('=').is_some_and(|(k, _)| k == key)
            || key == "class" && v.starts_with('.')
            || key == "id" && v.starts_with('#'))
    });
    if key == "class" {
        node.tokens.extend(
            val.split_ascii_whitespace()
                .map(|w| Box::from(format!(".{w}"))),
        );
    }
    if key == "id" {
        node.tokens.push(format!("#{val}").into())
    }
    if !matches!(key, "value" | "nonce" | "style") {
        node.tokens.push(format!("{key}={val}").into())
    }
}
pub(super) fn apply(node: &mut Element, op: &str, value: &str) {
    match op {
        "attribute" => {
            if let Some((key, v)) = value.split_once('=') {
                set(node, key, v)
            }
        }
        "add" | "toggle" => node.tokens.push(value.into()),
        "remove" => node.tokens.retain(|t| t.as_ref() != value),
        _ => {}
    }
}
pub(super) fn join(
    facts: &Data,
    j: usize,
    doc: &Data,
    i: usize,
    rules: &[Rule],
    emit: &mut impl FnMut(usize, Pos, &str, &str, usize, Pos),
    remaining: &mut usize,
) {
    let mut creations = std::borrow::Cow::Borrowed(facts.creations.as_slice());
    for transfer in &facts.transfers {
        let Some(sel) = Selector::parse(&transfer.source) else {
            continue;
        };
        for (k, node) in doc.elements.iter().enumerate() {
            *remaining = remaining.saturating_sub(1);
            if *remaining == 0 {
                return;
            }
            if !sel.matches(&doc.elements, k, None, remaining) {
                continue;
            }
            if let Some(fragment) = doc.fragments.iter().find(|f| f.origin == node.at) {
                if creations.len() + fragment.facts.len() > 512 {
                    *remaining = 0;
                    return;
                }
                emit(
                    j,
                    transfer.at,
                    "fragment-source",
                    &transfer.source,
                    i,
                    node.at,
                );
                let start = creations.len();
                creations
                    .to_mut()
                    .extend(fragment.facts.iter().cloned().map(|mut el| {
                        el.at = transfer.at;
                        el.parent = el.parent.map(|idx| idx + start);
                        Creation {
                            node: el,
                            host: Some(transfer.host.clone()),
                            actions: vec![],
                        }
                    }));
            }
            break;
        }
    }
    if creations.is_empty() {
        return;
    }
    let ordered = facts.needs_order() || rules.iter().any(|r| r.3.needs_order());
    // Only materialize a page overlay for scripts with insertions.
    let mut nodes = if creations.iter().any(|c| c.host.is_some()) {
        doc.elements.clone()
    } else {
        Vec::new()
    };
    let base = nodes.len();
    let mut siblings = if ordered {
        Siblings::index(&mut nodes)
    } else {
        Siblings::default()
    };
    let replacements: BTreeSet<_> = facts
        .queries
        .iter()
        .filter(|q| q.change.as_ref().is_some_and(|(op, _)| op == "html"))
        .map(|q| q.at)
        .collect();
    let mut replaced = HashMap::<usize, (Pos, Siblings)>::new();
    for v in creations.iter() {
        let mut node = v.node.clone();
        if let Some(parent) = node.parent {
            node.parent = Some(base + parent);
        } else if let Some(host) = &v.host
            && let Some(sel) = Selector::parse(host)
        {
            for k in 0..base {
                *remaining = remaining.saturating_sub(1);
                if *remaining == 0 {
                    return;
                }
                if sel.matches(&nodes, k, None, remaining) {
                    node.parent = Some(k);
                    break;
                }
            }
        }
        let k = nodes.len();
        nodes.push(node);
        if !ordered {
            continue;
        }
        // An innerHTML assignment starts a fresh sibling list for this host.
        let mut order = &mut siblings;
        if let Some(parent) = nodes[k].parent.filter(|&p| p < base) {
            if replacements.contains(&v.node.at)
                && replaced.get(&parent).is_none_or(|(at, _)| *at != v.node.at)
            {
                replaced.insert(parent, (v.node.at, Siblings::default()));
            }
            if let Some((_, list)) = replaced.get_mut(&parent) {
                order = list;
            }
        }
        order.add(&mut nodes, k);
    }
    // Structural selectors require the complete sibling list.
    for (k, v) in (base..).zip(creations.iter()) {
        let node = &nodes[k];
        for a in &v.actions {
            if let Some((kind, s)) = &a.change {
                emit(j, a.at, operation(kind), s, j, node.at);
                if let Some(handler) = a.handler {
                    emit(j, node.at, "event-handler", s, j, handler)
                }
            }
        }
        let Some(parent) = node.parent else { continue };
        emit(
            if parent >= base { j } else { i },
            nodes[parent].at,
            "generated-child",
            &node.tag,
            j,
            node.at,
        );
        *remaining = remaining.saturating_sub(rules.len() + facts.queries.len());
        if *remaining == 0 {
            return;
        }
        for (dst, name, to, sel) in rules {
            if sel.matches(&nodes, k, None, remaining) {
                emit(j, node.at, "generated-style", name, *dst, *to)
            }
        }
        for q in &facts.queries {
            if q.at > node.at
                && q.change.is_none()
                && Selector::parse(&q.selector)
                    .is_some_and(|s| s.matches(&nodes, k, None, remaining))
            {
                emit(j, q.at, "generated-target", &q.selector, j, node.at)
            }
        }
    }
}
