//! Frontends normalize template tags and event bindings before page-local joins.
use super::*;
pub(super) fn component(p: &Path) -> bool {
    matches!(
        p.extension().and_then(|s| s.to_str()),
        Some("vue" | "svelte")
    )
}
pub(super) fn jsx(p: &Path) -> bool {
    matches!(p.extension().and_then(|s| s.to_str()), Some("jsx" | "tsx"))
}
pub(super) fn attributes(
    m: &mut Module,
    text: &str,
    n: Node,
    at: Pos,
    tokens: &mut Vec<Box<str>>,
    react: bool,
) {
    let mut cur = n.walk();
    for attr in n
        .named_children(&mut cur)
        .filter(|v| matches!(v.kind(), "attribute" | "jsx_attribute"))
    {
        let Some(key) = attr.named_child(0) else {
            continue;
        };
        let name = raw(text, key);
        let mut val = attr.named_child(1).map_or("", |v| raw(text, v));
        if val.starts_with('{') && val.ends_with('}') {
            val = &val[1..val.len() - 1];
        }
        let quoted = val.starts_with(['\'', '"']);
        if quoted && val.len() >= 2 && val.ends_with(&val[..1]) {
            val = &val[1..val.len() - 1];
        }
        let event = name
            .strip_prefix('@')
            .or_else(|| name.strip_prefix("v-on:"))
            .or_else(|| name.strip_prefix("on:"))
            .or_else(|| name.strip_prefix("on").filter(|s| !s.is_empty()));
        if let Some(ev) = event {
            let handler = val.split('(').next().unwrap_or("").trim();
            let handler = if handler
                .chars()
                .all(|ch| ch.is_alphanumeric() || matches!(ch, '_' | '$'))
            {
                handler
            } else {
                ""
            };
            let event = ev
                .split(['.', '|'])
                .next()
                .unwrap_or("")
                .to_ascii_lowercase();
            if !event.is_empty() {
                data(m).handlers.push((
                    at,
                    event,
                    handler.chars().take(128).collect(),
                    pos(text, key, (0, 0)),
                ));
            }
            continue;
        }
        if react && !quoted && attr.named_child(1).is_some() {
            continue;
        }
        if !react
            && component(&m.path)
            && matches!(name, ":class" | "v-bind:class")
            && val.starts_with(['\'', '"'])
        {
            tokens.extend(
                val.trim_matches(['\'', '"'])
                    .split_ascii_whitespace()
                    .map(|w| Box::from(format!(".{w}"))),
            );
        }
        let key = if react && name == "className" {
            "class"
        } else {
            name
        };
        if react {
            match key {
                "class" => tokens.extend(
                    val.split_ascii_whitespace()
                        .map(|w| Box::from(format!(".{w}"))),
                ),
                "id" => tokens.push(format!("#{val}").into()),
                _ => {}
            }
        }
        if key.len() <= 64
            && val.len() <= 128
            && !matches!(key, "style" | "value" | "nonce")
            && !key.starts_with([':', '#'])
        {
            tokens.push(format!("{key}={val}").into());
        }
    }
}

pub(super) fn react(m: &mut Module, text: &str, n: Node) {
    let Some(tag) = n.named_child(0) else { return };
    let name = raw(text, tag);
    if !name.starts_with(|c: char| c.is_ascii_lowercase()) {
        return;
    }
    let at = pos(text, tag, (0, 0));
    let mut tokens = vec![];
    attributes(m, text, n, at, &mut tokens, true);
    let elements = &mut data(m).elements;
    let parent = codegraph_parser::ancestors(n)
        .filter(|p| p.kind() == "jsx_element")
        .filter_map(|p| p.named_child(0)?.named_child(0))
        .filter(|t| t.start_byte() != tag.start_byte())
        .find_map(|t| {
            let point = pos(text, t, (0, 0));
            elements.binary_search_by_key(&point, |v| v.at).ok()
        });
    elements.push(Element {
        order: Default::default(),
        tag: name.into(),
        tokens,
        parent,
        at,
    });
}
pub(super) fn join(
    doc: &Data,
    i: usize,
    scripts: &BTreeSet<usize>,
    files: &[Module],
    rules: &[Rule],
    emit: &mut impl FnMut(usize, Pos, &str, &str, usize, Pos),
    remaining: &mut usize,
) {
    for (at, event, name, site) in &doc.handlers {
        emit(i, *site, "template-event", event, i, *at);
        if name.is_empty() {
            continue;
        }
        let mut matches = scripts
            .iter()
            .filter_map(|&j| Some((j, files[j].language.dom.as_ref()?)))
            .flat_map(|(j, d)| {
                d.functions
                    .iter()
                    .filter(move |(s, _)| s == name)
                    .map(move |(_, p)| (j, *p))
            });
        if let Some((j, p)) = matches.next()
            && matches.next().is_none()
        {
            emit(i, *at, "event-handler", event, j, p)
        }
    }
    if !(jsx(&files[i].path) || component(&files[i].path)) {
        return;
    }
    for (k, node) in doc.elements.iter().enumerate() {
        *remaining = remaining.saturating_sub(rules.len());
        if *remaining == 0 {
            return;
        }
        for (dst, name, to, sel) in rules {
            if sel.matches(&doc.elements, k, None, remaining) {
                emit(i, node.at, "component-style", name, *dst, *to)
            }
        }
    }
}
