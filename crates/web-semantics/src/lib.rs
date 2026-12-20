//! Resource producers share path resolution and scoped symbol matching.
//! A selector token match is a candidate, not proof of a computed style.
use codegraph_core::graph::{Module, Relation};
pub use codegraph_dom as dom;

use codegraph_project::language;
pub use dom::edge as dom_edge;
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
};
use tree_sitter::Node;
use url::Url;

pub fn collect(m: &mut Module, text: &str, root: Node) -> bool {
    match language(&m.path) {
        #[cfg(feature = "css")]
        Some("css") => {
            codegraph_css_semantics::css(m, text, root, (0, 0));
            true
        }
        #[cfg(feature = "html")]
        Some("html") => {
            codegraph_html_semantics::collect(m, text, root, cfg!(feature = "typescript"), {
                #[cfg(feature = "css")]
                {
                    Some(codegraph_css_semantics::css)
                }
                #[cfg(not(feature = "css"))]
                {
                    None
                }
            });
            true
        }
        _ => {
            let _ = (text, root);
            false
        }
    }
}
pub const LANGUAGES: [&str; cfg!(feature = "html") as usize + cfg!(feature = "css") as usize] = [
    #[cfg(feature = "html")]
    "html",
    #[cfg(feature = "css")]
    "css",
];
pub fn supports(lang: &str) -> bool {
    LANGUAGES.contains(&lang)
}
pub fn resource(kind: &str) -> bool {
    matches!(kind, "stylesheet" | "script" | "css-import" | "hyperlink")
}

pub fn link(files: &mut [Module], paths: &HashMap<PathBuf, usize>) {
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

mod provider;
pub use provider::Provider;

pub fn relation(name: &str) -> bool {
    dom_edge(name)
        || matches!(
            name,
            "stylesheet"
                | "script"
                | "hyperlink"
                | "css-import"
                | "css-variant"
                | "selector"
                | "selector-candidate"
                | "dom-id"
                | "dom-class"
                | "custom-property"
                | "property-use"
                | "property-candidate"
        )
}
pub fn query_language(lang: &str) -> bool {
    supports(lang) || cfg!(feature = "typescript") && lang == "typescript"
}

pub fn candidate(kind: &str) -> bool {
    matches!(kind, "selector-candidate" | "property-candidate")
}
pub fn property_use(r: &Relation) -> bool {
    r.kind == "property-use"
}
pub fn property_definition(v: &Relation, r: &Relation, site: (usize, usize)) -> bool {
    v.kind == "custom-property" && v.symbol == r.symbol && (v.line, v.column) == site
}
