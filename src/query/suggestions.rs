//! Rank nearby identifiers. Never run a suggested query.
use super::*;

fn near(a: &str, b: &str) -> bool {
    if a.len() > 128 || b.len() > 128 || a.len() < 3 {
        return false;
    }
    let mut a = a.chars();
    let mut b = b.chars();
    loop {
        let (x, y) = (a.next(), b.next());
        if x != y {
            return a.as_str() == b.as_str()
                || x.is_some_and(|c| b.as_str().strip_prefix(c) == Some(a.as_str()))
                || y.is_some_and(|c| a.as_str().strip_prefix(c) == Some(b.as_str()))
                || matches!((x,y),(Some(x),Some(y)) if a.next()==Some(y) && b.next()==Some(x) && a.as_str()==b.as_str());
        }
        if x.is_none() {
            return true;
        }
    }
}
// Only compare whole components, with at most one extra word on either side.
fn words(name: &str) -> Vec<String> {
    if name.len() > 128 || !name.is_ascii() {
        return Vec::new();
    }
    let mut parts = Vec::new();
    for part in name.split(['_', '-']).filter(|s| !s.is_empty()) {
        let bytes = part.as_bytes();
        let mut start = 0;
        for i in 1..bytes.len() {
            if bytes[i].is_ascii_uppercase()
                && (bytes[i - 1].is_ascii_lowercase()
                    || bytes.get(i + 1).is_some_and(u8::is_ascii_lowercase))
            {
                parts.push(part[start..i].to_ascii_lowercase());
                start = i;
            }
        }
        parts.push(part[start..].to_ascii_lowercase());
    }
    parts
}

fn rank(name: &str, parts: &[String], candidate: &str) -> Option<u8> {
    if name == candidate {
        return Some(0);
    }
    if name.eq_ignore_ascii_case(candidate) {
        return Some(1);
    }
    if near(name, candidate) {
        return Some(2);
    }
    if parts.len() < 2 {
        return None;
    }
    let other = words(candidate);
    let (short, long) = if parts.len() <= other.len() {
        (parts, other.as_slice())
    } else {
        (other.as_slice(), parts)
    };
    if short.len() < 2 {
        return None;
    }
    if short == long {
        return Some(3);
    }
    if long.len() != short.len() + 1 || short.iter().filter(|s| s.len() > 1).count() < 2 {
        return None;
    }
    let same = short.iter().zip(long).take_while(|(a, b)| a == b).count();
    // Break word-level ties in favor of the spelling the caller used.
    let same_spelling = name.starts_with(candidate)
        || candidate.starts_with(name)
        || name.ends_with(candidate)
        || candidate.ends_with(name);
    (short[same..] == long[same + 1..]).then_some(if same_spelling { 4 } else { 5 })
}

impl Report {
    pub(crate) fn suggest(&mut self, index: &Index, args: &Args, target: &str) {
        if position(target).is_some()
            || self
                .rows
                .iter()
                .any(|r| r.target == target && r.kind != "none")
        {
            return;
        }
        let Ok(graph) = index.graph() else { return };
        let (owner, name) = target.rsplit_once('.').unwrap_or(("", target));
        let parts = words(name);
        let mut ranked = std::collections::BTreeSet::new();
        for module in &graph.files {
            if args
                .lang
                .as_deref()
                .is_some_and(|l| language(&module.path) != Some(l))
            {
                continue;
            }
            let mut add = |distance: u8, label: &str, line: usize, col: usize| {
                let mismatch =
                    !owner.is_empty() && label.rsplit_once('.').is_none_or(|(o, _)| o != owner);
                ranked.insert((
                    distance,
                    mismatch,
                    format!("{label} {}:{line}:{col}", module.path.display()),
                ));
                if ranked.len() > 3 {
                    ranked.pop_last();
                }
            };
            for f in &module.functions {
                if (args.tests || !f.test)
                    && let Some(distance) = rank(name, &parts, &f.name)
                {
                    add(distance, &f.label(), f.line, f.col);
                }
            }
            for r in module.relations.iter().filter(|r| r.kind == "variant") {
                if let Some((_, variant)) = r.symbol.rsplit_once('.')
                    && let Some(distance) = rank(name, &parts, variant)
                {
                    add(distance, &r.symbol, r.line, r.column);
                }
            }
        }
        if !ranked.is_empty() {
            self.suggestions.insert(
                target.into(),
                ranked.into_iter().map(|(_, _, s)| s).collect(),
            );
        }
    }
}
