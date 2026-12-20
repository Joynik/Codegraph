//! Resource producers share path resolution and scoped symbol matching.
//! A selector token match is a candidate, not proof of a computed style.
pub(super) mod dom;
use super::{Module, Relation, language};
use crate::syntax::{parse, raw, walk};
pub use dom::edge as dom_edge;
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
};
use tree_sitter::Node;
use url::Url;

fn emit(m: &mut Module, kind: &str, symbol: &str, n: Node, text: &str, origin: (usize, usize)) {
    let (line, col) = super::extract::coordinates(text, n);
    m.relations.push(Relation {
        kind: kind.into(),
        symbol: symbol.into(),
        detail: String::new(),
        line: line + origin.0,
        column: col + if line == 1 { origin.1 } else { 0 },
    });
}

fn css(m: &mut Module, text: &str, root: Node, origin: (usize, usize)) {
    walk(root, |n| {
        dom::rule(m, text, n, origin);
        let s = raw(text, n);
        match n.kind() {
            "at_rule" if s.starts_with("@custom-variant") => {
                if let Some(name) = s.split_whitespace().nth(1) {
                    emit(
                        m,
                        "css-variant",
                        name.trim_end_matches(';'),
                        n,
                        text,
                        origin,
                    );
                }
            }
            "class_name"
                if text.as_bytes().get(n.start_byte().saturating_sub(1)) == Some(&b'.') =>
            {
                emit(m, "selector", &format!(".{s}"), n, text, origin)
            }
            "id_name" => emit(m, "selector", &format!("#{s}"), n, text, origin),
            "property_name" if s.starts_with("--") => {
                emit(m, "custom-property", s, n, text, origin)
            }
            "plain_value"
                if s.starts_with("--")
                    && crate::syntax::ancestors(n).any(|a| {
                        a.kind() == "call_expression" && raw(text, a).starts_with("var(")
                    }) =>
            {
                emit(m, "property-use", s, n, text, origin)
            }
            "import_statement" => {
                if let Some(v) = n.named_child(0) {
                    let s = raw(text, v).trim();
                    let s = s
                        .strip_prefix("url(")
                        .and_then(|v| v.strip_suffix(')'))
                        .unwrap_or(s)
                        .trim()
                        .trim_matches(['\'', '"']);
                    emit(m, "css-import", s, v, text, origin)
                }
            }
            _ => {}
        }
    })
}

pub(super) fn collect(m: &mut Module, text: &str, root: Node) -> bool {
    let mut document = dom::Document::default();
    match language(&m.path) {
        Some("css") => css(m, text, root, (0, 0)),
        Some("html") => walk(root, |n| {
            if !document.active(n) {
                return;
            }
            if n.kind() == "raw_text" && n.parent().is_some_and(|p| p.kind() == "script_element") {
                dom::inline(m, text, n);
                return;
            }
            if n.kind() == "raw_text" && n.parent().is_some_and(|p| p.kind() == "style_element") {
                let body = raw(text, n);
                let (row, col) = super::extract::coordinates(text, n);
                match parse(Path::new("inline.css"), body) {
                    Ok(Some(tree)) => css(m, body, tree.root_node(), (row - 1, col - 1)),
                    _ => m.flag(crate::graph::AnalysisIssue::Embedded),
                }
            }
            if !matches!(n.kind(), "start_tag" | "self_closing_tag") {
                return;
            }
            let Some(tag) = n.named_child(0) else { return };
            let tag = raw(text, tag).to_ascii_lowercase();
            let begin = m.relations.len();
            let mut executable = true;
            let mut src = None;
            let mut href = None;
            let mut sheet = false;
            let mut cursor = n.walk();
            for attr in n
                .named_children(&mut cursor)
                .filter(|a| a.kind() == "attribute")
            {
                let (Some(key), Some(mut v)) = (attr.named_child(0), attr.named_child(1)) else {
                    continue;
                };
                if v.kind() == "quoted_attribute_value" {
                    let Some(inner) = v.named_child(0) else {
                        continue;
                    };
                    v = inner;
                }
                let value = raw(text, v);
                match raw(text, key).to_ascii_lowercase().as_str() {
                    "rel" => {
                        sheet = value
                            .split_ascii_whitespace()
                            .any(|s| s.eq_ignore_ascii_case("stylesheet"))
                    }
                    "href" => href = Some(v),
                    "src" if tag == "script" => src = Some(v),
                    "type" if tag == "script" => {
                        executable = matches!(
                            value
                                .split(';')
                                .next()
                                .unwrap_or("")
                                .trim()
                                .to_ascii_lowercase()
                                .as_str(),
                            "" | "module"
                                | "text/javascript"
                                | "application/javascript"
                                | "text/ecmascript"
                                | "application/ecmascript"
                        )
                    }
                    "id" => emit(m, "dom-id", &format!("#{value}"), v, text, (0, 0)),
                    "class" => {
                        let (mut line, mut column) = super::extract::coordinates(text, v);
                        let mut previous = 0;
                        for word in value.split_ascii_whitespace() {
                            let offset = word.as_ptr() as usize - value.as_ptr() as usize;
                            for c in value[previous..offset].chars() {
                                if c == '\n' {
                                    line += 1;
                                    column = 1;
                                } else {
                                    column += 1;
                                }
                            }
                            previous = offset;
                            m.relations.push(Relation {
                                kind: "dom-class".into(),
                                symbol: format!(".{word}"),
                                detail: String::new(),
                                line,
                                column,
                            });
                        }
                    }
                    _ => {}
                }
            }
            if let Some(v) = src
                && executable
            {
                emit(m, "script", raw(text, v), v, text, (0, 0));
            }
            document.element(m, text, n, begin, executable && src.is_none());
            if let Some(v) = href {
                let kind = match tag.as_str() {
                    "link" if sheet => "stylesheet",
                    "base" => "base-url",
                    "a" => "hyperlink",
                    _ => return,
                };
                emit(m, kind, raw(text, v), v, text, (0, 0));
            }
        }),
        _ => return false,
    }
    true
}

pub const LANGUAGES: [&str; 2] = ["html", "css"];
pub fn supports(lang: &str) -> bool {
    LANGUAGES.contains(&lang)
}
pub fn resource(kind: &str) -> bool {
    matches!(kind, "stylesheet" | "script" | "css-import" | "hyperlink")
}

pub(super) fn link(files: &mut [Module], paths: &HashMap<PathBuf, usize>) {
    for m in files
        .iter_mut()
        .filter(|m| language(&m.path).is_some_and(supports))
    {
        m.relations
            .retain(|r| !matches!(r.kind.as_str(), "selector-candidate" | "property-candidate"));
        let Ok(url) = Url::from_file_path(Path::new("/").join(&m.path)) else {
            continue;
        };
        let base = m
            .relations
            .iter()
            .find(|r| r.kind == "base-url")
            .map_or(Some(url.clone()), |r| url.join(&r.symbol).ok());
        for r in m.relations.iter_mut().filter(|r| resource(&r.kind)) {
            r.detail.clear();
            let s = r.symbol.trim();
            if s.is_empty() || s.starts_with(['#', '/']) || Url::parse(s).is_ok() {
                continue;
            }
            if let Some(path) = base
                .as_ref()
                .and_then(|u| u.join(s).ok())
                .and_then(|u| u.to_file_path().ok())
                && let Ok(local) = path.strip_prefix("/")
                && paths.contains_key(local)
            {
                r.detail = local.display().to_string();
            }
        }
    }
    for i in 0..files.len() {
        if !language(&files[i].path).is_some_and(supports) {
            continue;
        }
        let mut seen = HashSet::new();
        let mut todo = vec![i];
        let mut defs: HashMap<&str, Vec<(usize, usize, usize)>> = HashMap::new();
        while let Some(j) = todo.pop() {
            if !seen.insert(j) {
                continue;
            }
            for r in &files[j].relations {
                match r.kind.as_str() {
                    "stylesheet" | "css-import" => {
                        if let Some(k) = paths.get(Path::new(&r.detail))
                            && language(&files[*k].path) == Some("css")
                        {
                            todo.push(*k)
                        }
                    }
                    "selector" | "custom-property" => defs
                        .entry(&r.symbol)
                        .or_default()
                        .push((j, r.line, r.column)),
                    _ => {}
                }
            }
        }
        let mut extra = Vec::new();
        let mut truncated = false;
        'sources: for r in &files[i].relations {
            let kind = match r.kind.as_str() {
                "dom-id" | "dom-class" => "selector-candidate",
                "property-use" => "property-candidate",
                _ => continue,
            };
            for &(j, line, col) in defs.get(r.symbol.as_str()).into_iter().flatten() {
                if extra.len() >= 8192 {
                    truncated = true;
                    break 'sources;
                }
                extra.push(Relation {
                    kind: kind.into(),
                    detail: format!("{}:{line}:{col}", files[j].path.display()),
                    ..r.clone()
                });
            }
        }
        if truncated {
            files[i].links_incomplete = true
        }
        files[i].relations.extend(extra);
    }
}
