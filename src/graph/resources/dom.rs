//! Document-local joins between language-neutral queries, elements and rules.
//! Persist source facts so changing one stylesheet can relink unchanged scripts.
pub(in crate::graph) mod script;
mod selector;
use super::*;
use selector::Selector;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

type Pos = (usize, usize);
#[derive(Default, Clone, Serialize, Deserialize)]
pub(in crate::graph) struct Data {
    elements: Vec<Element>,
    rules: Vec<(String, Pos)>,
    queries: Vec<Query>,
    imports: Vec<String>,
}
#[derive(Clone, Serialize, Deserialize)]
struct Element {
    tag: String,
    tokens: Vec<String>,
    parent: Option<usize>,
    at: Pos,
}
#[derive(Clone, Serialize, Deserialize)]
struct Query {
    selector: String,
    all: bool,
    at: Pos,
    change: Option<(String, String)>,
}
fn data(m: &mut Module) -> &mut Data {
    m.dom.get_or_insert_default()
}
fn pos(text: &str, n: Node, origin: Pos) -> Pos {
    let (row, col) = crate::graph::extract::coordinates(text, n);
    (row + origin.0, col + if row == 1 { origin.1 } else { 0 })
}
pub(super) fn rule(m: &mut Module, text: &str, n: Node, origin: Pos) {
    if n.parent().is_some_and(|p| p.kind() == "selectors")
        && Selector::parse(raw(text, n)).is_some()
        && !crate::syntax::ancestors(n).any(|a| {
            a.kind() == "rule_set"
                && a.parent().is_some_and(|p| {
                    p.kind() == "block" && p.parent().is_some_and(|q| q.kind() == "rule_set")
                })
        })
    {
        data(m)
            .rules
            .push((raw(text, n).into(), pos(text, n, origin)));
    }
}
#[derive(Default)]
pub(super) struct Document {
    stack: Vec<(usize, usize)>,
    inert_until: usize,
}
impl Document {
    pub(super) fn active(&self, n: Node) -> bool {
        n.start_byte() >= self.inert_until
    }
    pub(super) fn element(
        &mut self,
        m: &mut Module,
        text: &str,
        n: Node,
        begin: usize,
        executable: bool,
    ) {
        let Some(tag) = n.named_child(0) else { return };
        let name = raw(text, tag).to_ascii_lowercase();
        let end = n.parent().map_or(n.end_byte(), |p| p.end_byte());
        if name == "template" || name == "script" && !executable {
            self.inert_until = end;
        }
        while self
            .stack
            .last()
            .is_some_and(|&(until, _)| until <= n.start_byte())
        {
            self.stack.pop();
        }
        let tokens = m.relations[begin..]
            .iter()
            .filter(|r| matches!(r.kind.as_str(), "dom-class" | "dom-id"))
            .map(|r| r.symbol.clone())
            .collect();
        let elements = &mut data(m).elements;
        let parent = self.stack.last().map(|v| v.1);
        self.stack.push((end, elements.len()));
        elements.push(Element {
            tag: name,
            tokens,
            parent,
            at: pos(text, tag, (0, 0)),
        });
    }
}
pub(super) fn inline(m: &mut Module, text: &str, n: Node) {
    let body = raw(text, n);
    if !body.contains("document") && !body.contains("import") {
        return;
    }
    let (row, col) = pos(text, n, (0, 0));
    match parse(Path::new("inline.js"), body) {
        Ok(Some(tree)) => walk(tree.root_node(), |s| {
            script::observe(m, body, s, (row - 1, col - 1))
        }),
        _ => m.incomplete = true,
    }
}

pub(in crate::graph) fn link(g: &mut crate::graph::Graph, paths: &HashMap<PathBuf, usize>) {
    for m in &mut g.files {
        m.relations.retain(|r| !edge(&r.kind));
    }
    let mut additions: HashMap<usize, Vec<Relation>> = HashMap::new();
    let mut limited = HashSet::new();
    for (i, page) in g
        .files
        .iter()
        .enumerate()
        .filter(|(_, m)| language(&m.path) == Some("html"))
    {
        let Some(doc) = page.dom.as_deref() else {
            continue;
        };
        let mut scripts = BTreeSet::new();
        let mut rules = vec![];
        let mut todo = vec![i];
        let mut seen = HashSet::new();
        while let Some(j) = todo.pop() {
            if !seen.insert(j) {
                continue;
            }
            let m = &g.files[j];
            if let Some(facts) = m.dom.as_deref() {
                if !facts.queries.is_empty() {
                    scripts.insert(j);
                }
                for source in &facts.imports {
                    if let Some(k) = g.script_file(&m.path, source, paths)
                        && language(&g.files[k].path) == Some("typescript")
                    {
                        todo.push(k)
                    }
                }
                for (name, at) in &facts.rules {
                    if let Some(sel) = Selector::parse(name) {
                        rules.push((j, name, *at, sel))
                    }
                }
            }
            for r in &m.relations {
                let lang = match r.kind.as_str() {
                    "script" => "typescript",
                    "stylesheet" | "css-import" => "css",
                    _ => continue,
                };
                if let Some(&k) = paths.get(Path::new(&r.detail))
                    && language(&g.files[k].path) == Some(lang)
                {
                    todo.push(k)
                }
            }
        }
        let mut matched = HashSet::new();
        let mut emit = |src: usize, at: Pos, kind: &str, symbol: &str, dst: usize, to: Pos| {
            let rows = additions.entry(src).or_default();
            if rows.len() >= 8192 {
                limited.insert(src);
                return;
            }
            rows.push(Relation {
                kind: kind.into(),
                symbol: symbol.into(),
                line: at.0,
                column: at.1,
                detail: format!("{}:{}:{}", g.files[dst].path.display(), to.0, to.1),
            });
        };
        // Bound the cross product on generated pages with thousands of selectors.
        let mut remaining = 4_000_000usize;
        'scripts: for j in scripts {
            let Some(facts) = g.files[j].dom.as_deref() else {
                continue;
            };
            for q in &facts.queries {
                let Some(choices) = q
                    .selector
                    .split(',')
                    .map(Selector::parse)
                    .collect::<Option<Vec<_>>>()
                else {
                    continue;
                };
                for (k, node) in doc.elements.iter().enumerate() {
                    remaining = remaining.saturating_sub(choices.len());
                    if remaining == 0 {
                        break 'scripts;
                    }
                    if !choices
                        .iter()
                        .any(|sel| sel.matches(&doc.elements, k, None))
                    {
                        continue;
                    }
                    if let Some((op, class)) = &q.change {
                        emit(
                            j,
                            q.at,
                            "class-change",
                            &format!("{op} {class}"),
                            i,
                            node.at,
                        );
                    } else {
                        emit(j, q.at, "dom-target", &q.selector, i, node.at);
                    }
                    let added = q
                        .change
                        .as_ref()
                        .filter(|(op, _)| op != "remove")
                        .map(|(_, token)| token.as_str());
                    if matched.insert((k, added)) {
                        remaining = remaining.saturating_sub(rules.len());
                        if remaining == 0 {
                            break 'scripts;
                        }
                        for (dst, name, to, sel) in &rules {
                            if sel.matches(&doc.elements, k, added)
                                && (added.is_none() || !sel.matches(&doc.elements, k, None))
                            {
                                emit(
                                    i,
                                    node.at,
                                    if added.is_some() {
                                        "class-style"
                                    } else {
                                        "dom-style"
                                    },
                                    name,
                                    *dst,
                                    *to,
                                );
                            }
                        }
                    }
                    if !q.all {
                        break;
                    }
                }
            }
        }
        if remaining == 0 {
            limited.insert(i);
        }
    }
    for (i, rows) in additions {
        g.files[i].relations.extend(rows)
    }
    for i in limited {
        g.files[i].incomplete = true
    }
}
pub fn edge(kind: &str) -> bool {
    matches!(
        kind,
        "dom-target" | "dom-style" | "class-change" | "class-style"
    )
}
