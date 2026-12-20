//! Document-local joins between language-neutral queries, elements and rules.
//! Persist source facts so changing one stylesheet can relink unchanged scripts.
mod generated;
mod markup;
pub(in crate::graph) mod script;
mod selector;
use super::*;
use selector::Selector;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

// Build sibling positions once per document. Appended nodes only update
// the previous last child and previous last sibling with the same tag.
#[derive(Default, Clone)]
struct Order {
    previous: Option<usize>,
    before: usize,
    same_before: usize,
    has_next: bool,
    same_next: bool,
}
#[derive(Default)]
struct Siblings {
    last: HashMap<Option<usize>, usize>,
    same: HashMap<(Option<usize>, Box<str>), usize>,
}
impl Siblings {
    fn index(nodes: &mut [Element]) -> Self {
        let mut table = Self::default();
        for i in 0..nodes.len() {
            table.add(nodes, i);
        }
        table
    }
    fn add(&mut self, nodes: &mut [Element], i: usize) {
        let parent = nodes[i].parent;
        let previous = self.last.insert(parent, i);
        let same = self.same.insert((parent, nodes[i].tag.clone()), i);
        let mut order = Order {
            previous,
            ..Default::default()
        };
        if let Some(k) = previous {
            nodes[k].order.has_next = true;
            order.before = nodes[k].order.before + 1;
        }
        if let Some(k) = same {
            nodes[k].order.same_next = true;
            order.same_before = nodes[k].order.same_before + 1;
        }
        nodes[i].order = order;
    }
}
type Pos = (usize, usize);
use crate::graph::inference::Fragment;
#[derive(Clone, Serialize, Deserialize)]
struct Transfer {
    at: Pos,
    source: String,
    host: String,
}
#[derive(Default, Clone, Serialize, Deserialize)]
pub(in crate::graph) struct Data {
    elements: Vec<Element>,
    rules: Vec<(String, Pos)>,
    queries: Vec<Query>,
    imports: Vec<String>,
    handlers: Vec<(Pos, String, String, Pos)>,
    functions: Vec<(String, Pos)>,
    creations: Vec<generated::Creation>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    fragments: Vec<Fragment<Vec<Element>>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    transfers: Vec<Transfer>,
}
#[derive(Clone, Serialize, Deserialize)]
struct Element {
    #[serde(skip)]
    order: Order,
    #[serde(rename = "t")]
    tag: Box<str>,
    #[serde(rename = "a", default, skip_serializing_if = "Vec::is_empty")]
    tokens: Vec<Box<str>>,
    #[serde(rename = "p")]
    parent: Option<usize>,
    #[serde(rename = "s")]
    at: Pos,
}
#[derive(Clone, Serialize, Deserialize)]
struct Query {
    selector: String,
    all: bool,
    at: Pos,
    change: Option<(String, String)>,
    handler: Option<Pos>,
}
impl Data {
    fn needs_order(&self) -> bool {
        fn structural(s: &str) -> bool {
            s.contains(['+', '~']) || s.contains("-child") || s.contains("-of-type")
        }
        self.queries.iter().any(|q| structural(&q.selector))
            || self
                .creations
                .iter()
                .any(|v| v.host.as_deref().is_some_and(structural))
            || self
                .transfers
                .iter()
                .any(|v| structural(&v.source) || structural(&v.host))
    }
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
        if name == "template" && !markup::component(&m.path) || name == "script" && !executable {
            self.inert_until = end;
        }
        while self
            .stack
            .last()
            .is_some_and(|&(until, _)| until <= n.start_byte())
        {
            self.stack.pop();
        }
        let mut tokens: Vec<Box<str>> = m.relations[begin..]
            .iter()
            .filter(|r| matches!(r.kind.as_str(), "dom-class" | "dom-id"))
            .map(|r| r.symbol.as_str().into())
            .collect();
        let at = pos(text, tag, (0, 0));
        markup::attributes(m, text, n, at, &mut tokens, false);
        if name == "textarea"
            && let Some(end) = n
                .parent()
                .and_then(|owner| {
                    owner.child_by_field_name("end_tag").or_else(|| {
                        owner.named_child(owner.named_child_count().checked_sub(1)? as _)
                    })
                })
                .filter(|end| end.kind() == "end_tag")
        {
            generated::capture(m, at, &text[n.end_byte()..end.start_byte()]);
        }
        let elements = &mut data(m).elements;
        let parent = self.stack.last().map(|v| v.1);
        self.stack.push((end, elements.len()));
        elements.push(Element {
            order: Default::default(),
            tag: name.into(),
            tokens,
            parent,
            at,
        });
    }
}
pub(super) fn inline(m: &mut Module, text: &str, n: Node) {
    let body = raw(text, n);
    if !markup::component(&m.path)
        && !body.contains("document")
        && !body.contains("import")
        && !body.contains("function")
        && !body.contains("=>")
    {
        return;
    }
    let (row, col) = pos(text, n, (0, 0));
    match parse(Path::new("inline.js"), body) {
        Ok(Some(tree)) => walk(tree.root_node(), |s| {
            script::observe(m, body, s, (row - 1, col - 1))
        }),
        _ => m.flag(crate::graph::AnalysisIssue::Embedded),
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
        .filter(|(_, m)| language(&m.path) == Some("html") || markup::jsx(&m.path))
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
                if !facts.queries.is_empty()
                    || !facts.creations.is_empty()
                    || !facts.functions.is_empty()
                {
                    scripts.insert(j);
                }
                for source in &facts.imports {
                    if let Some(path) = crate::graph::import_path(&m.path, source)
                        && language(&path) == Some("css")
                        && let Some(&k) = paths.get(&path)
                    {
                        todo.push(k);
                        continue;
                    }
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
        let needs_order = rules.iter().any(|r| r.3.needs_order())
            || scripts
                .iter()
                .any(|&j| g.files[j].dom.as_deref().is_some_and(Data::needs_order));
        let mut indexed;
        let doc = if needs_order && !doc.elements.is_empty() {
            indexed = doc.clone();
            Siblings::index(&mut indexed.elements);
            &indexed
        } else {
            doc
        };
        let mut matched = HashSet::new();
        let mut overlay = None;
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
        markup::join(
            doc,
            i,
            &scripts,
            &g.files,
            &rules,
            &mut emit,
            &mut remaining,
        );
        'scripts: for j in scripts {
            let Some(facts) = g.files[j].dom.as_deref() else {
                continue;
            };
            generated::join(facts, j, doc, i, &rules, &mut emit, &mut remaining);
            for q in &facts.queries {
                let Some(choices) = Selector::list(&q.selector) else {
                    continue;
                };
                for (k, node) in doc.elements.iter().enumerate() {
                    remaining = remaining.saturating_sub(choices.len());
                    if remaining == 0 {
                        break 'scripts;
                    }
                    if !choices
                        .iter()
                        .any(|sel| sel.matches(&doc.elements, k, None, &mut remaining))
                    {
                        continue;
                    }
                    if let Some((op, value)) = &q.change
                        && matches!(op.as_str(), "event" | "style" | "attribute" | "html")
                    {
                        let kind = operation(op);
                        emit(j, q.at, kind, value, i, node.at);
                        if let Some(handler) = q.handler {
                            emit(i, node.at, "event-handler", value, j, handler);
                        }
                    } else if let Some((op, class)) = &q.change {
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
                    if let Some((op, v)) = &q.change
                        && op == "attribute"
                    {
                        remaining = remaining.saturating_sub(rules.len());
                        if remaining == 0 {
                            break 'scripts;
                        }
                        let changed = overlay.get_or_insert_with(|| doc.elements.clone());
                        generated::apply(&mut changed[k], op, v);
                        for (dst, name, to, sel) in &rules {
                            if sel.matches(changed, k, None, &mut remaining)
                                && !sel.matches(&doc.elements, k, None, &mut remaining)
                                && remaining > 0
                            {
                                emit(i, node.at, "attribute-style", name, *dst, *to);
                            }
                        }
                        changed[k] = node.clone();
                    }
                    let added = q
                        .change
                        .as_ref()
                        .filter(|(op, _)| matches!(op.as_str(), "add" | "toggle"))
                        .map(|(_, token)| token.as_str());
                    if matched.insert((k, added)) {
                        remaining = remaining.saturating_sub(rules.len());
                        if remaining == 0 {
                            break 'scripts;
                        }
                        for (dst, name, to, sel) in &rules {
                            if sel.matches(&doc.elements, k, added, &mut remaining)
                                && (added.is_none()
                                    || !sel.matches(&doc.elements, k, None, &mut remaining))
                                && remaining > 0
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
    for (i, mut rows) in additions {
        // A shared module can describe the same local operation in many pages.
        rows.sort_unstable_by(|a, b| {
            (a.line, a.column, &a.kind, &a.symbol, &a.detail)
                .cmp(&(b.line, b.column, &b.kind, &b.symbol, &b.detail))
        });
        rows.dedup_by(|a, b| {
            a.line == b.line
                && a.column == b.column
                && a.kind == b.kind
                && a.symbol == b.symbol
                && a.detail == b.detail
        });
        g.files[i].relations.extend(rows)
    }
    for i in limited {
        g.files[i].links_incomplete = true
    }
}
pub fn edge(kind: &str) -> bool {
    matches!(
        kind,
        "dom-target"
            | "fragment-source"
            | "dom-style"
            | "class-change"
            | "class-style"
            | "dom-event"
            | "event-handler"
            | "dom-write"
            | "dom-attribute"
            | "dom-html"
            | "generated-child"
            | "generated-style"
            | "generated-target"
            | "component-style"
            | "template-event"
            | "attribute-style"
    )
}
type Rule<'a> = (usize, &'a String, Pos, Selector<'a>);
fn operation(op: &str) -> &'static str {
    match op {
        "event" => "dom-event",
        "style" => "dom-write",
        "attribute" => "dom-attribute",
        "html" => "dom-html",
        _ => "class-change",
    }
}
