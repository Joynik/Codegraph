//! Only translate edits inside complete Swift function bodies.
use std::{collections::HashSet, path::Path};
use xxhash_rust::xxh3::xxh3_128;
pub struct Edit {
    pub before: u128,
    pub after: u128,
    pub rows: Rows,
    pub names: HashSet<String>,
}

struct Span {
    old: std::ops::RangeInclusive<usize>,
    new_end: usize,
}

// Spans follow source order. Each new closing row already includes the
// cumulative effect of every preceding insertion and deletion.
pub struct Rows(Vec<Span>);

impl Rows {
    pub fn contains(&self, row: &usize) -> bool {
        let i = self.0.partition_point(|span| span.old.end() < row);
        self.0.get(i).is_some_and(|span| span.old.contains(row))
    }
}

impl Edit {
    pub fn shift(&self, row: usize) -> Option<usize> {
        let spans = &self.rows.0;
        let i = spans.partition_point(|span| *span.old.end() < row);
        let Some(previous) = spans[..i].last() else {
            return Some(row);
        };
        previous.new_end.checked_add(row - previous.old.end())
    }
}

fn body(tree: &tree_sitter::Tree, text: &str, at: usize) -> Option<tree_sitter::Range> {
    let mut node = tree.root_node().descendant_for_byte_range(at, at)?;
    while node.kind() != "function_body" {
        node = node.parent()?;
    }
    let function = node.parent()?;
    if function.kind() != "function_declaration" || function.has_error() {
        return None;
    }
    let range = node.range();
    if !text[node.byte_range()].starts_with('{')
        || !text[node.byte_range()].ends_with('}')
        || !text[range.end_byte..].split('\n').next()?.trim().is_empty()
    {
        return None;
    }
    Some(range)
}

pub fn edit(path: &Path, old: &str, new: &str) -> Option<Edit> {
    if old == new || old.contains("#sourceLocation") {
        return None;
    }
    let old_tree = codegraph_parser::parse(path, old).ok()??;
    let new_tree = codegraph_parser::parse(path, new).ok()??;
    let mut names = HashSet::new();
    let mut spans = Vec::new();
    let (mut left, mut right) = (0, 0);
    // Each mismatch must be inside matching function braces. Advancing
    // past both closing braces keeps the next comparison aligned.
    loop {
        let a = old.get(left..)?;
        let b = new.get(right..)?;
        let Some(offset) = a.bytes().zip(b.bytes()).position(|(x, y)| x != y) else {
            if a.len() != b.len() {
                return None;
            }
            break;
        };
        let from = body(&old_tree, old, left + offset)?;
        let to = body(&new_tree, new, right + offset)?;
        let start = from.start_byte + 1;
        let next = to.start_byte + 1;
        if old.get(left..start)? != new.get(right..next)? {
            return None;
        }
        let before = old.get(start..from.end_byte - 1)?;
        let after = new.get(next..to.end_byte - 1)?;
        if before.len() + after.len() > 32768 {
            return None;
        }
        collect_names(&mut names, before, after)?;
        spans.push(Span {
            old: from.start_point.row + 1..=from.end_point.row + 1,
            new_end: to.end_point.row + 1,
        });
        left = from.end_byte;
        right = to.end_byte;
    }
    Some(Edit {
        before: xxh3_128(old.as_bytes()),
        after: xxh3_128(new.as_bytes()),
        rows: Rows(spans),
        names,
    })
}

fn collect_names(names: &mut HashSet<String>, before: &str, after: &str) -> Option<()> {
    // Over-select names, including function values and overloads. A local
    // alias can hide the callee from the syntax graph. Reject syntax that
    // could introduce declarations or spell identifiers indirectly.
    for text in [before, after] {
        if !text.is_ascii() || text.contains(['#', '@', '`', '\\', '\r']) {
            return None;
        }
        for name in text
            .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
            .filter(|s| !s.is_empty())
        {
            if matches!(
                name,
                "func"
                    | "class"
                    | "struct"
                    | "enum"
                    | "protocol"
                    | "extension"
                    | "typealias"
                    | "macro"
            ) {
                return None;
            }
            names.insert(name.to_owned());
        }
    }
    Some(())
}
