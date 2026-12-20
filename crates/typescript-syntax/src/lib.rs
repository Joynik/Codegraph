use codegraph_api::inference::Ty;
use codegraph_syntax::{field, raw};
use std::collections::BTreeMap;
use tree_sitter::Node;
type Imports = BTreeMap<String, (String, String)>;
pub fn children(n: Node) -> impl Iterator<Item = Node> {
    (0..n.named_child_count())
        .filter_map(move |i| n.named_child(i as _))
        .filter(|n| !n.is_extra())
}
pub fn body(n: Node) -> Option<Node> {
    let mut b = n.child_by_field_name("body")?;
    while b.kind() == "parenthesized_expression" {
        b = b.named_child(0)?;
    }
    Some(b)
}
pub fn arg(n: Node) -> Option<Node> {
    n.child_by_field_name("arguments")?.named_child(0)
}
pub fn react<'a>(m: &'a Imports, fun: &'a str) -> Option<&'a str> {
    let (key, member) = fun.split_once('.').unwrap_or((fun, ""));
    let (source, original) = m.get(key)?;
    if source != "react" {
        return None;
    }
    if member.is_empty() {
        Some(original)
    } else if matches!(original.as_str(), "default" | "*") {
        Some(member)
    } else {
        None
    }
}
pub fn test_title<'a>(m: &Imports, text: &str, n: Node<'a>, file_test: bool) -> Option<Node<'a>> {
    if !matches!(n.kind(), "arrow_function" | "function_expression") {
        return None;
    }
    let args = n.parent().filter(|v| v.kind() == "arguments")?;
    if args.named_child(1) != Some(n) {
        return None;
    }
    let fun = field(text, args.parent()?, "function")?;
    let base = fun
        .strip_suffix(".only")
        .or_else(|| fun.strip_suffix(".skip"))
        .unwrap_or(fun);
    let original = match m.get(base) {
        Some((src, name))
            if matches!(
                src.as_str(),
                "vitest" | "@jest/globals" | "@playwright/test"
            ) || file_test && src.starts_with('.') =>
        {
            name
        }
        None if file_test => base,
        _ => return None,
    };
    if !matches!(original, "test" | "it") {
        return None;
    }
    let title = args.named_child(0)?;
    (matches!(title.kind(), "string" | "template_string")
        && title.end_byte() - title.start_byte() <= 512)
        .then_some(title)
}
pub fn dynamic(text: &str, n: Node) -> Option<String> {
    if field(text, n, "function")? != "import" {
        return None;
    }
    let path = arg(n)?;
    (path.kind() == "string").then(|| raw(text, path).trim_matches(['\'', '"']).into())
}
pub fn ungroup(mut n: Node) -> Node {
    while n.kind() == "parenthesized_expression" {
        let Some(v) = n.named_child(0) else { break };
        n = v;
    }
    n
}
pub fn ty(s: &str, d: u8) -> Option<Ty> {
    if d > 12 {
        return None;
    }
    let s = s.trim_start_matches(':').trim();
    if let Some(inner) = s.strip_suffix("[]") {
        return Some(Ty("Array".into(), vec![ty(inner, d + 1)?], 0));
    }
    if let Some((name, inner)) = s.strip_suffix('>').and_then(|a| a.split_once('<')) {
        return Some(Ty(name.into(), vec![ty(inner, d + 1)?], 0));
    }
    (!s.is_empty() && s.chars().all(|c| c.is_alphanumeric() || "_$".contains(c)))
        .then(|| Ty::named(s))
}
