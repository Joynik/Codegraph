//! A single syntax tree per changed file feeds both language and bridge extractors.
mod embedded;
mod recovery;
pub use recovery::Recovery;
mod related;
use anyhow::{Context, Result};
use codegraph_api::language;
use std::collections::HashMap;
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
    let grammar = match language(path) {
        Some("rust") => codegraph_rust::LANGUAGE,
        Some("html") => html::LANGUAGE,
        Some("css") => css::LANGUAGE,
        Some("dart") => dart::LANGUAGE,
        Some("swift") => swift::LANGUAGE,
        Some("python") => python::LANGUAGE,
        Some("typescript") if path.extension().is_some_and(|x| x == "tsx" || x == "jsx") => {
            typescript::LANGUAGE_TSX
        }
        Some("typescript") => typescript::LANGUAGE_TYPESCRIPT,
        _ => return Ok(None),
    };
    let input = embedded::prepare(path, text);
    let mut parser = Parser::new();
    parser.set_language(&grammar.into())?;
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
pub fn walk<'tree>(root: Node<'tree>, mut f: impl FnMut(Node<'tree>)) {
    walk_pruned(root, |node| {
        f(node);
        true
    })
}

/// Visit named nodes in source order. Return false to skip a node's descendants.
pub fn walk_pruned<'tree>(root: Node<'tree>, mut descend: impl FnMut(Node<'tree>) -> bool) {
    let mut cursor = root.walk();
    loop {
        let node = cursor.node();
        if (!node.is_named() || descend(node)) && cursor.goto_first_child() {
            continue;
        }
        while !cursor.goto_next_sibling() {
            if !cursor.goto_parent() {
                return;
            }
        }
    }
}
pub fn raw<'a>(text: &'a str, n: Node) -> &'a str {
    &text[n.byte_range()]
}
pub fn field<'a>(text: &'a str, n: Node, key: &str) -> Option<&'a str> {
    n.child_by_field_name(key).map(|v| raw(text, v))
}
pub fn ancestors(n: Node<'_>) -> impl Iterator<Item = Node<'_>> {
    std::iter::successors(n.parent(), |v| v.parent())
}

// Evaluate with test=false. Other predicates depend on the target and features.
// Only a definite false excludes the item from every production build.
fn cfg_without_tests(text: &str, group: Node, op: &str, depth: u8) -> Option<bool> {
    if depth == 0 {
        return None;
    }
    let mut cursor = group.walk();
    let tokens: Vec<_> = group
        .children(&mut cursor)
        .filter(|n| !n.is_extra() && !matches!(n.kind(), "(" | ")"))
        .collect();
    let mut values = tokens
        .split(|n| n.kind() == ",")
        .filter(|part| !part.is_empty())
        .map(|part| match part {
            [id] if raw(text, *id) == "test" => Some(false),
            [op, inner] if inner.kind() == "token_tree" => {
                cfg_without_tests(text, *inner, raw(text, *op), depth - 1)
            }
            _ => None,
        });
    match op {
        "cfg" => values.next().flatten(),
        "not" => values.next().flatten().map(|v| !v),
        "all" | "any" => {
            let all = op == "all";
            let mut result = Some(all);
            for value in values {
                if value == Some(!all) {
                    return value;
                }
                if value.is_none() {
                    result = None;
                }
            }
            result
        }
        _ => None,
    }
}

// Inspect the attribute path rather than searching arbitrary arguments and doc strings.
pub fn rust_test_item(text: &str, item: Node) -> bool {
    if item.kind() == "mod_item" && field(text, item, "name") == Some("tests") {
        return true;
    }
    if !matches!(item.kind(), "mod_item" | "function_item" | "impl_item") {
        return false;
    }
    std::iter::successors(item.prev_named_sibling(), |n| n.prev_named_sibling())
        .take_while(|n| {
            matches!(
                n.kind(),
                "attribute_item" | "line_comment" | "block_comment"
            )
        })
        .filter(|n| n.kind() == "attribute_item")
        .filter_map(|n| n.named_child(0))
        .any(|attr| {
            let Some(path) = attr.named_child(0) else {
                return false;
            };
            match raw(text, path).rsplit("::").next() {
                Some("test") => true,
                Some("cfg") => attr
                    .child_by_field_name("arguments")
                    .is_some_and(|args| cfg_without_tests(text, args, "cfg", 32) == Some(false)),
                _ => false,
            }
        })
}

#[derive(Default)]
pub struct RustTestScopes(Vec<std::ops::Range<tree_sitter::Point>>);
impl RustTestScopes {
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

// Only the binding side introduces a name. Object keys, type annotations
// and default expressions may refer to completely different symbols.
pub fn loop_binding(text: &str, n: Node, name: &str) -> bool {
    n.kind() == "for_in_statement"
        && n.child_by_field_name("left")
            .is_some_and(|pattern| js_binds(text, pattern, name))
}
pub fn js_binds(text: &str, n: Node, name: &str) -> bool {
    match n.kind() {
        "identifier" | "shorthand_property_identifier_pattern" => raw(text, n) == name,
        "pair_pattern" => n
            .child_by_field_name("value")
            .is_some_and(|v| js_binds(text, v, name)),
        "object_assignment_pattern" | "assignment_pattern" => n
            .child_by_field_name("left")
            .is_some_and(|v| js_binds(text, v, name)),
        "optional_parameter" | "required_parameter" => n
            .child_by_field_name("pattern")
            .is_some_and(|v| js_binds(text, v, name)),
        "import_specifier" => {
            field(text, n, "alias").or_else(|| field(text, n, "name")) == Some(name)
        }
        "import_statement" | "import_clause" | "namespace_import" | "named_imports"
        | "rest_pattern" | "array_pattern" | "object_pattern" | "formal_parameters" => {
            let mut cursor = n.walk();
            n.named_children(&mut cursor)
                .any(|v| js_binds(text, v, name))
        }
        _ => false,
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

// A type annotation such as Props<typeof Button> does not bind Button.
pub fn parameter_binds(text: &str, params: Node, name: &str) -> bool {
    if matches!(
        params.kind(),
        "formal_parameters" | "object_pattern" | "array_pattern"
    ) {
        return js_binds(text, params, name);
    }
    let binding = params.child_by_field_name("pattern").unwrap_or(params);
    raw(text, binding)
        .split(|c: char| !c.is_alphanumeric() && c != '_' && c != '$')
        .any(|word| word == name)
}

// Keep candidate declarations per block. Whether a binding is visible still
// depends on the name and position of each individual call.
pub type BlockBindings<'tree> = HashMap<usize, Vec<Node<'tree>>>;
pub fn block_bindings<'a, 'tree>(
    a: Node<'tree>,
    bindings: &'a mut BlockBindings<'tree>,
) -> &'a [Node<'tree>] {
    bindings.entry(a.id()).or_insert_with(|| {
        let mut cursor = a.walk();
        a.named_children(&mut cursor)
            .filter(|s| match s.kind() {
                "expression_statement" => {
                    s.named_child(0).is_some_and(|v| v.kind() == "assignment")
                }
                "let_declaration" | "lexical_declaration" | "variable_declaration" => true,
                _ => false,
            })
            .collect()
    })
}
pub fn coordinates(text: &str, n: Node) -> (usize, usize) {
    let point = n.start_position();
    (
        point.row + 1,
        1 + text[n.start_byte() - point.column..n.start_byte()]
            .chars()
            .count(),
    )
}

pub use codegraph_python as python;

pub use codegraph_typescript as typescript;

pub use codegraph_swift as swift;

pub use codegraph_dart as dart;

pub use codegraph_html as html;

pub fn emit(
    relations: &mut Vec<codegraph_api::Relation>,
    kind: &str,
    symbol: &str,
    n: Node,
    text: &str,
    origin: (usize, usize),
) {
    let (line, col) = coordinates(text, n);
    relations.push(codegraph_api::Relation {
        kind: kind.into(),
        symbol: symbol.into(),
        detail: String::new(),
        line: line + origin.0,
        column: col + if line == 1 { origin.1 } else { 0 },
    });
}

pub use codegraph_css as css;
