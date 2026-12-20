//! Retry grammar gaps on byte-aligned views. Only the parser sees the changed bytes.
use super::*;
use std::ops::Range;

#[derive(Clone, Copy)]
pub(crate) struct Recovery {
    pub line: usize,
    pub column: usize,
    pub construct: &'static str,
}

impl Recovery {
    fn at(text: &str, offset: usize, construct: &'static str) -> Self {
        let prefix = &text[..offset];
        Self {
            line: prefix.bytes().filter(|b| *b == b'\n').count() + 1,
            column: prefix
                .rsplit('\n')
                .next()
                .unwrap_or_default()
                .chars()
                .count()
                + 1,
            construct,
        }
    }
}

// Include anonymous missing tokens. Stop at the outer error to avoid double counting.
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
    let (candidate, note) = match language(path)? {
        "rust" => rust::patterns(text, &mut parse).or_else(|| {
            let offset = text.find("str![")?;
            let view = text.replace("str![", "mac![");
            let tree = parse(view.as_bytes())?;
            (!tree.root_node().has_error()).then(|| {
                (
                    tree,
                    Recovery::at(text, offset, "Rust primitive macro name"),
                )
            })
        })?,
        "swift" => {
            let view = text.replace("\"/*", "\"/x").replace("prefix +", "prefiX +");
            let offset = view.bytes().zip(text.bytes()).position(|(a, b)| a != b)?;
            let candidate = parse(view.as_bytes())?;
            if candidate.root_node().has_error() {
                return None;
            }
            (
                candidate,
                Recovery::at(text, offset, "Swift contextual token"),
            )
        }
        _ => return None,
    };
    improves(tree.root_node(), candidate.root_node()).then_some((candidate, note))
}

mod rust {
    use super::*;

    // An ERROR may swallow a whole match, including later attributes. Probe the
    // possible spans first, then restore every span outside a field pattern.
    fn field(root: Node, range: &Range<usize>) -> bool {
        let Some(pattern) = root.descendant_for_byte_range(range.start, range.end) else {
            return false;
        };
        if pattern.kind() != "struct_pattern" || pattern.has_error() {
            return false;
        }
        let mut cursor = pattern.walk();
        pattern
            .children(&mut cursor)
            .find(|child| child.start_byte() >= range.end && !child.is_extra())
            .is_some_and(|next| next.kind() == "field_pattern")
    }

    fn mask(text: &str, ranges: &[Range<usize>]) -> Vec<u8> {
        let mut view = text.as_bytes().to_vec();
        for r in ranges {
            for b in &mut view[r.clone()] {
                if !matches!(*b, b'\r' | b'\n') {
                    *b = b' ';
                }
            }
        }
        view
    }

    pub(super) fn patterns(
        text: &str,
        parse: &mut impl FnMut(&[u8]) -> Option<Tree>,
    ) -> Option<(Tree, Recovery)> {
        let mut spans = Vec::new();
        let mut end = 0;
        for (start, _) in text.match_indices("#[cfg") {
            if start < end {
                continue;
            }
            let tail = &text[start..text.floor_char_boundary((start + 4096).min(text.len()))];
            let Some((attr, _)) = tail.split_once(']') else {
                continue;
            };
            let args = attr[5..].trim();
            if !args.starts_with('(') || !args.ends_with(')') {
                continue;
            }
            if spans.len() == 256 {
                return None;
            }
            end = start + attr.len() + 1;
            spans.push(start..end);
        }
        if spans.is_empty() {
            return None;
        }
        let mut candidate = parse(&mask(text, &spans))?;
        let count = spans.len();
        spans.retain(|r| field(candidate.root_node(), r));
        let first = spans.first()?.start;
        if count != spans.len() {
            drop(candidate);
            candidate = parse(&mask(text, &spans))?;
            if !spans.iter().all(|r| field(candidate.root_node(), r)) {
                return None;
            }
        }
        // Reject malformed token trees instead of making broken attributes disappear.
        let mut check = String::new();
        for span in &spans {
            check.push_str(&text[span.clone()]);
            check.push('\n');
        }
        check.push_str("struct Check;");
        let attrs = parse(check.as_bytes())?;
        let root = attrs.root_node();
        if root.has_error()
            || root.named_child_count() != spans.len() + 1
            || !(0..spans.len()).all(|i| {
                root.named_child(i as u32)
                    .is_some_and(|n| n.kind() == "attribute_item")
            })
        {
            return None;
        }
        Some((
            candidate,
            Recovery::at(text, first, "Rust #[cfg] on a pattern field"),
        ))
    }
}
