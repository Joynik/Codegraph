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
        path: path.into(),
        incomplete: tree.has_error(),
        ..Default::default()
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
    registry::collect(module, text, tree, registrations)
}
