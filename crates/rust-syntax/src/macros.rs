//! Recognize expression regions only. Never expand procedural or user macros.
use super::*;

pub fn expression(
    imports: &BTreeMap<String, (String, String)>,
    text: &str,
    node: Node,
    id: Node,
) -> bool {
    let Some(name) = field(text, node, "macro") else {
        return false;
    };
    let import = imports.get(name);
    let (namespace, op) = name
        .rsplit_once("::")
        .or_else(|| import.map(|(a, b)| (a.as_str(), b.as_str())))
        .unwrap_or(("", name));
    match (namespace, op) {
        ("snapbox" | "", "assert_data_eq" | "assert_eq_path")
        | ("pretty_assertions" | "assert_matches", "assert_eq" | "assert_ne")
        | ("insta", "assert_snapshot" | "assert_debug_snapshot" | "assert_json_snapshot") => true,
        ("tokio" | "futures" | "futures_util", "join" | "try_join") => true,
        ("tokio" | "futures" | "futures_util", "select" | "select_biased") => {
            region(text, id, true)
        }
        ("" | "std" | "core", "matches") => region(text, id, false),
        (
            "" | "std" | "core",
            "assert" | "assert_eq" | "assert_ne" | "debug_assert" | "debug_assert_eq"
            | "debug_assert_ne" | "format" | "format_args" | "println" | "eprintln" | "vec"
            | "write" | "writeln" | "panic",
        ) => true,
        _ => false,
    }
}

// A select arm begins with a binding pattern. A matches! invocation starts
// with an expression, followed by a pattern and an optional guard.
fn region(text: &str, id: Node, select: bool) -> bool {
    let Some(top) = ancestors(id)
        .take_while(|n| n.kind() == "token_tree")
        .last()
    else {
        return false;
    };
    let mut cursor = top.walk();
    let mut expr = !select;
    let mut body = false;
    for token in top.children(&mut cursor).take(4096) {
        if token.end_byte() > id.start_byte() {
            return expr;
        }
        match raw(text, token) {
            "=" if select && !body => expr = true,
            "=>" if select => {
                expr = true;
                body = true
            }
            "," if !select => expr = false,
            "," if body => {
                expr = false;
                body = false
            }
            "if" if !select => expr = true,
            _ if body && token.kind() == "token_tree" && raw(text, token).starts_with('{') => {
                expr = false;
                body = false
            }
            _ => {}
        }
    }
    false
}

// Inner token trees have no lexical declarations in the Rust AST. Refuse
// outer receiver inference when an arm or local pattern rebinds the name.
pub(super) fn rebound(text: &str, base: Node) -> bool {
    let name = raw(text, base);
    let mut remaining = 4096usize;
    for tree in ancestors(base).take_while(|n| n.kind() == "token_tree") {
        let mut cursor = tree.walk();
        let mut binding = false;
        let mut arm = false;
        let mut in_body = false;
        let mut pattern = false;
        for token in tree
            .children(&mut cursor)
            .take_while(|t| t.end_byte() <= base.start_byte())
        {
            let word = raw(text, token);
            if remaining == 0 {
                return true;
            }
            remaining -= 1;
            match word {
                "let" => binding = true,
                "=" => {
                    binding = false;
                    arm = pattern;
                    pattern = false
                }
                "=>" => in_body = true,
                "," if in_body => {
                    arm = false;
                    in_body = false;
                    pattern = false
                }
                ";" => {
                    binding = false;
                    pattern = false
                }
                _ if word.len() <= 512
                    && word
                        .split(|c: char| !c.is_alphanumeric() && c != '_')
                        .any(|s| s == name) =>
                {
                    if binding {
                        return true;
                    }
                    if !in_body {
                        pattern = true
                    }
                }
                _ => {}
            }
        }
        if arm && in_body {
            return true;
        }
    }
    false
}
