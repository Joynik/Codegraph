//! Retry grammar gaps on byte-aligned views. Only the parser sees the changed bytes.
use super::*;
use std::ops::Range;

fn damage(root: Node) -> Option<Vec<Range<usize>>> {
    let mut ranges = Vec::new();
    let mut cursor = root.walk();
    loop {
        let n = cursor.node();
        if n.is_error() || n.is_missing() {
            if ranges.len() == 256 {
                return None;
            }
            ranges.push(n.byte_range());
        } else if n.has_error() && cursor.goto_first_child() {
            continue;
        }
        while !cursor.goto_next_sibling() {
            if !cursor.goto_parent() {
                return Some(ranges);
            }
        }
    }
}

fn improves(old: Node, new: Node) -> bool {
    // Do not trade a clean declaration for an apparent reduction in errors.
    let mut cursor = old.walk();
    for node in old
        .named_children(&mut cursor)
        .filter(|n| !n.has_error() && !n.is_extra())
    {
        let span = node.byte_range();
        if !new
            .named_descendant_for_byte_range(span.start, span.end)
            .is_some_and(|n| {
                std::iter::successors(Some(n), |n| n.parent())
                    .any(|v| v.byte_range() == span && v.kind() == node.kind() && !v.has_error())
            })
        {
            return false;
        }
    }
    if !new.has_error() {
        return true;
    }
    let (Some(before), Some(after)) = (damage(old), damage(new)) else {
        return false;
    };
    let cost = |ranges: &[Range<usize>]| ranges.iter().map(|r| r.len() + 1).sum::<usize>();
    !after.is_empty()
        && cost(&after) < cost(&before)
        && after.iter().all(|r| {
            before
                .iter()
                .any(|prior| prior.start <= r.start && prior.end >= r.end)
        })
}

pub(super) fn retry(
    path: &Path,
    text: &str,
    tree: &Tree,
    mut parse: impl FnMut(&[u8]) -> Option<Tree>,
) -> Option<(Tree, Recovery)> {
    let (candidate, note) = codegraph_languages::retry(path, text, &mut parse)?;
    improves(tree.root_node(), candidate.root_node()).then_some((candidate, note))
}
