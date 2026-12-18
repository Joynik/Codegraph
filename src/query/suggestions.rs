//! Rank exact, case-insensitive and one-edit neighbors. Never run a suggested query.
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
        let mut ranked = std::collections::BTreeSet::new();
        for module in &graph.files {
            if args
                .lang
                .as_deref()
                .is_some_and(|l| language(&module.path) != Some(l))
            {
                continue;
            }
            let mut add = |candidate: &str, label: &str, line: usize, col: usize| {
                let distance = if name == candidate {
                    0
                } else if name.eq_ignore_ascii_case(candidate) {
                    1
                } else if near(name, candidate) {
                    2
                } else {
                    return;
                };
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
                    && (name.eq_ignore_ascii_case(&f.name) || near(name, &f.name))
                {
                    add(&f.name, &f.label(), f.line, f.col);
                }
            }
            for r in module.relations.iter().filter(|r| r.kind == "variant") {
                if let Some((_, variant)) = r.symbol.rsplit_once('.') {
                    add(variant, &r.symbol, r.line, r.column);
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
