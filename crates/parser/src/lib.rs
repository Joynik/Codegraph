//! Parse using the enabled grammar registry.
#[cfg(feature = "rust")]
use codegraph_rust_syntax::rust_test_item;
pub use codegraph_syntax::*;
mod embedded;
mod recovery;
pub use recovery::Recovery;
mod related;
use anyhow::{Context, Result};
use codegraph_languages::language;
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
    let input = embedded::prepare(path, text);
    let mut parser = Parser::new();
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
    if tree.root_node().has_error()
        && let Some((better, note)) = recovery::retry(path, text, &tree, parse)
    {
        return Ok(Some((better, Some(note))));
    }
    Ok(Some((tree, None)))
}
#[derive(Default)]
pub struct RustTestScopes(Vec<std::ops::Range<tree_sitter::Point>>);
impl RustTestScopes {
    #[cfg(not(feature = "rust"))]
    pub fn parse(_text: &str) -> Result<Self> {
        Ok(Self::default())
    }
    #[cfg(feature = "rust")]
    pub fn parse(text: &str) -> Result<Self> {
        let mut ranges = Self::default();
        if text.contains("test")
            && let Some(tree) = parse(Path::new("source.rs"), text)?
        {
            walk(tree.root_node(), |n| {
                if rust_test_item(text, n) {
                    ranges.0.push(n.start_position()..n.end_position());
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

// Only show simple destructuring. Never copy a guard, literal or adjacent arm.
fn dispatch(site: Node, text: &str) -> Option<String> {
    let arm = ancestors(site)
        .take_while(|n| !matches!(n.kind(), "function_item" | "closure_expression"))
        .find(|n| n.kind() == "match_arm")?;
    if site.start_byte() < arm.child_by_field_name("value")?.start_byte() {
        return None;
    }
    let pattern = arm.child_by_field_name("pattern")?;
    let item = pattern.named_child(0)?;
    if item.kind() != "struct_pattern" || item.end_byte() - item.start_byte() > 128 {
        return None;
    }
    let name = field(text, item, "type")?;
    let fields = raw(text, item)
        .strip_prefix(name)?
        .trim()
        .strip_prefix('{')?
        .strip_suffix('}')?;
    if !name.contains("::")
        || !fields
            .chars()
            .all(|c| c.is_alphabetic() || c.is_whitespace() || "_,.".contains(c))
    {
        return None;
    }
    let fields = fields.split_whitespace().collect::<Vec<_>>().join(" ");
    Some(format!(
        "{name} {{ {fields} }}@{}",
        item.start_position().row + 1
    ))
}

/// Extract bounded evidence for one-based Unicode positions, parsing each source once.
pub fn evidence(
    path: &Path,
    text: &str,
    sites: &[(usize, usize, bool)],
) -> Result<Vec<Option<String>>> {
    let tree = parse(path, text)?;
    let mut related = tree
        .as_ref()
        .filter(|_| language(path) == Some("rust"))
        .map(|t| related::Related::collect(t.root_node(), text));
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
                let node = chain().find(|n| {
                    matches!(
                        n.kind(),
                        "function_item"
                            | "function_definition"
                            | "function_declaration"
                            | "method_definition"
                            | "arrow_function"
                    )
                })?;
                (node, node.child_by_field_name("body")?.start_byte())
            } else {
                let node = chain().find(|n| {
                    matches!(
                        n.kind(),
                        "call_expression"
                            | "call"
                            | "macro_invocation"
                            | "jsx_opening_element"
                            | "jsx_self_closing_element"
                    )
                })?;
                (node, node.end_byte())
            };
            let guard = chain()
                .take_while(|n| {
                    !matches!(
                        n.kind(),
                        "function_item"
                            | "function_definition"
                            | "function_declaration"
                            | "method_definition"
                            | "arrow_function"
                    )
                })
                .find_map(|n| {
                    if !matches!(n.kind(), "if_expression" | "if_statement") {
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
            if !definition
                && related.is_some()
                && let Some(arm) = dispatch(leaf, text)
            {
                call = format!("{arm} ⇒ {call}");
            }
            if !definition && let Some(hint) = related.as_mut().and_then(|r| r.hints(leaf, text)) {
                call.push_str(&format!(" [before: {hint}]"));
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
