//! Parse with registered grammars and per-language source hooks.
pub use codegraph_syntax::*;

mod recovery;

use anyhow::{Context, Result};

use std::path::Path;
use tree_sitter::{Node, Parser, Tree};

pub fn timeout_ms() -> u64 {
    static LIMIT: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *LIMIT.get_or_init(|| {
        std::env::var("CODEGRAPH_PARSE_TIMEOUT_MS")
            .ok()
            .and_then(|v| v.parse::<u64>().ok())
            .unwrap_or(2000)
            .clamp(10, 60000)
    })
}
pub fn parse(path: &Path, text: &str) -> Result<Option<Tree>> {
    Ok(parse_report(path, text)?.map(|(tree, _)| tree))
}

pub fn parse_report(path: &Path, text: &str) -> Result<Option<(Tree, Option<Recovery>)>> {
    let Some(provider) = codegraph_languages::detect(path) else {
        return Ok(None);
    };
    let grammar = (provider.grammar)(path);
    let input = codegraph_languages::prepare(path, text);
    // A worker owns at most one parser. Take it out before calling any language hook.
    thread_local! { static IDLE: std::cell::Cell<Option<Parser>> = const {std::cell::Cell::new(None)}; }
    let mut parser = IDLE.with(|slot| slot.take()).unwrap_or_default();
    parser.set_language(&grammar)?;
    let timeout = std::time::Duration::from_millis(timeout_ms());
    let started = std::time::Instant::now();
    let mut progress = |_: &tree_sitter::ParseState| {
        if started.elapsed() >= timeout {
            std::ops::ControlFlow::Break(())
        } else {
            std::ops::ControlFlow::Continue(())
        }
    };
    let mut parse = |input: &[u8]| {
        if started.elapsed() >= timeout {
            return None;
        }
        let options = tree_sitter::ParseOptions::new().progress_callback(&mut progress);
        parser.parse_with_options(
            &mut |offset, _| input.get(offset..).unwrap_or_default(),
            None,
            Some(options),
        )
    };
    let tree = parse(&input).context("source parse interrupted")?;
    let recovered = tree
        .root_node()
        .has_error()
        .then(|| recovery::retry(path, text, &tree, parse))
        .flatten();
    // A cancelled recovery may otherwise resume on the next file.
    parser.reset();
    IDLE.with(|slot| slot.set(Some(parser)));
    Ok(Some(recovered.map_or((tree, None), |(better, note)| {
        (better, Some(note))
    })))
}
#[derive(Default)]
pub struct TestScopes(Vec<std::ops::Range<tree_sitter::Point>>);
impl TestScopes {
    pub fn parse(path: &Path, text: &str) -> Result<Self> {
        let mut ranges = Self::default();
        if let Some(test_item) = codegraph_languages::source_rules(path).test_item
            && let Some(tree) = parse(path, text)?
        {
            walk(tree.root_node(), |n| {
                if test_item(text, n) {
                    ranges.0.push(n.start_position()..n.end_position())
                }
            });
        }
        Ok(ranges)
    }
    pub fn contains(&self, row: usize, byte_column: usize) -> bool {
        let point = tree_sitter::Point::new(row, byte_column);
        self.0.iter().any(|range| range.contains(&point))
    }
}

/// Extract bounded evidence for one-based Unicode positions, parsing each source once.
pub fn evidence(
    path: &Path,
    text: &str,
    sites: &[(usize, usize, bool)],
) -> Result<Vec<Option<String>>> {
    let tree = parse(path, text)?;
    let rules = codegraph_languages::source_rules(path);
    let mut related = tree
        .as_ref()
        .and_then(|tree| rules.context.map(|build| build(tree.root_node(), text)));
    let lines: Vec<_> = text.split('\n').collect();
    Ok(sites
        .iter()
        .map(|&(row, col, definition)| {
            let line = *lines.get(row.checked_sub(1)?)?;
            let byte = line.char_indices().nth(col.checked_sub(1)?)?.0;
            let p = tree_sitter::Point::new(row - 1, byte);
            let leaf = tree
                .as_ref()?
                .root_node()
                .named_descendant_for_point_range(p, p)?;
            let chain = || std::iter::once(leaf).chain(ancestors(leaf));
            let (piece, end) = if definition {
                let node = chain().find(|n| rules.definitions.contains(&n.kind()))?;
                (node, node.child_by_field_name("body")?.start_byte())
            } else {
                let node = chain().find(|n| rules.calls.contains(&n.kind()))?;
                (node, node.end_byte())
            };
            let guard = chain()
                .take_while(|n| !rules.definitions.contains(&n.kind()))
                .find_map(|n| {
                    if !rules.guards.contains(&n.kind()) {
                        return None;
                    }
                    let branch = n.child_by_field_name("consequence")?;
                    (branch.start_byte() <= leaf.start_byte()
                        && leaf.end_byte() <= branch.end_byte())
                    .then(|| n.child_by_field_name("condition"))
                    .flatten()
                });
            let clip = |node: Node, end: usize, n: usize| {
                let s = &text[node.start_byte()..end];
                let mut indent = false;
                let mut chars = s.trim_end().char_indices().filter_map(|(offset, c)| {
                    if indent && matches!(c, ' ' | '\t' | '\r' | '\n') {
                        return None;
                    }
                    let newline = matches!(c, '\r' | '\n');
                    // Preserve spaces inside multiline literals and comments.
                    let at = node.start_byte() + offset;
                    indent = newline
                        && node
                            .descendant_for_byte_range(at, at + 1)
                            .is_some_and(|part| {
                                part.child_count() > 0 && !part.kind().contains("string")
                            });
                    Some(if newline { ' ' } else { c })
                });
                let mut out = chars.by_ref().take(n).collect::<String>();
                if chars.next().is_some() {
                    out.push('…');
                }
                out
            };
            let mut call = clip(piece, end, 180);
            if !definition && let Some(r) = related.as_mut() {
                r.enrich(leaf, text, &mut call);
            }
            Some(if let Some(condition) = guard {
                format!("if {} ⇒ {call}", clip(condition, condition.end_byte(), 80))
            } else {
                call
            })
        })
        .collect())
}

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

pub mod incremental;
