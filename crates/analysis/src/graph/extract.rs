use super::*;
use std::collections::BTreeSet;
use tree_sitter::Node;

pub(super) use crate::syntax::coordinates;
pub fn extract(
    path: &Path,
    text: &str,
    tree: Node,
    registrations: &BTreeSet<(usize, usize)>,
    recovery: Option<crate::syntax::Recovery>,
) -> Module {
    let mut module = Module {
        endpoints: vec![],
        builds: vec![],
        dom: None,
        dart_imports: vec![],
        facts: None,
        path: path.into(),
        functions: vec![],
        relations: vec![],
        imports: BTreeMap::new(),
        globs: vec![],
        inline: vec![],
        children: vec![],
        child_paths: BTreeMap::new(),
        exports: BTreeMap::new(),
        bases: BTreeMap::new(),
        python_bases: BTreeMap::new(),
        swift_hashes: None,
        swift: None,
        incomplete: tree.has_error(),
        issues: Vec::new(),
        links_incomplete: false,
        indirect: vec![],
    };
    if let Some(note) = recovery {
        module.relations.push(Relation {
            kind: "parser-recovery".into(),
            symbol: language(path).unwrap_or_default().into(),
            detail: note.construct.into(),
            line: note.line,
            column: note.column,
        });
    }
    if tree.has_error() {
        let mut cursor = tree.walk();
        while !cursor.node().is_error() && !cursor.node().is_missing() && cursor.goto_first_child()
        {
            while !cursor.node().has_error() && cursor.goto_next_sibling() {}
        }
        let (line, col) = coordinates(text, cursor.node());
        module.flag(AnalysisIssue::Syntax(line, col));
        let n = cursor.node();
        let detail = if n.is_missing() {
            format!("missing {}", n.kind())
        } else {
            format!(
                "unexpected syntax in {}",
                n.parent().map_or("source", |p| p.kind())
            )
        };
        module.relations.push(Relation {
            kind: "parse-error".into(),
            symbol: language(path).unwrap_or_default().into(),
            detail,
            line,
            column: col,
        });
    }
    if resources::collect(&mut module, text, tree) {
        return module;
    }
    if language(path) == Some("dart") {
        dart::collect(&mut module, text, tree, interop::observe);
        return module;
    }
    if language(path) == Some("swift") {
        swift::collect(&mut module, text, tree, interop::observe);
        return module;
    }
    match language(path) {
        Some("rust") => rust::scan::collect(
            module,
            text,
            tree,
            registrations,
            interop::observe,
            relations::record,
        ),
        Some("python") => python::scan::collect(
            module,
            text,
            tree,
            registrations,
            interop::observe,
            relations::record,
        ),
        Some("typescript") => typescript::scan::collect(
            module,
            text,
            tree,
            registrations,
            interop::observe,
            |m, text, n, l| {
                resources::dom::script::observe(m, text, n, (0, 0));
                relations::record(m, text, n, l)
            },
        ),
        _ => module,
    }
}
