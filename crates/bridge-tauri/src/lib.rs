//! Rules share the file parser. Only positioned evidence survives publication.
pub mod tauri;
use codegraph_languages::language;
use codegraph_syntax as syntax;

pub use codegraph_ipc::Rule;
pub use codegraph_ipc::{Edge, Fact, Kind, Link, Site};
#[cfg(test)]
use std::path::Path;
pub use tauri::RULE;
#[test]
fn independently_registered_rule_receives_the_parsed_tree() {
    let rules = [
        tauri::RULE,
        Rule {
            id: 2,
            version: 1,
            languages: &["rust"],
            extensions: &["rs"],
            extract: |path, text, node, out| {
                out.push(Fact {
                    file_site: Site::at(path, text, node),
                    mechanism: 2,
                    name: "demo".into(),
                    kind: Kind::Command,
                })
            },
            link: |facts, _| {
                facts
                    .iter()
                    .map(|f| Edge {
                        frontend: f.file_site.clone(),
                        backend: f.file_site.clone(),
                        registration: f.file_site.clone(),
                        caller: "demo".into(),
                        command: f.name.clone(),
                    })
                    .collect()
            },
        },
    ];
    let path = Path::new("demo.rs");
    let text = "fn demo() {}";
    let tree = codegraph_parser::parse(path, text).unwrap().unwrap();
    let mut facts = vec![];
    codegraph_ipc::collect("rust", &rules, path, text, tree.root_node(), &mut facts);
    let links = codegraph_ipc::resolve(&rules, &facts, &std::collections::BTreeSet::new());
    assert_eq!(links.len(), 1);
    assert_eq!(links[0].mechanism, 2);
}

pub fn backend(lang: &str) -> bool {
    lang == "rust"
}
pub fn requires_index(base: &std::path::Path, lang: &str) -> bool {
    backend(lang)
        && (base.join("src-tauri").is_dir() || CONFIGS.iter().any(|name| base.join(name).is_file()))
}

const CONFIGS: [&str; 3] = ["tauri.conf.json", "tauri.conf.json5", "Tauri.toml"];

/// Resolve relative output paths lexically. Never follow a manifest path on disk.
fn frontend_root(base: &std::path::Path, dist: &str) -> Option<std::path::PathBuf> {
    use std::path::{Component, Path};
    if dist.contains("://") {
        return None;
    }
    let mut root = base.to_owned();
    for part in Path::new(dist).components() {
        match part {
            Component::Normal(s) => root.push(s),
            Component::CurDir => (),
            Component::ParentDir if root.pop() => (),
            _ => return None,
        }
    }
    if matches!(
        root.file_name()?.to_str()?,
        "build" | "dist" | "out" | "www" | "public"
    ) {
        root.pop();
    }
    Some(root)
}

fn distribution(file: &std::path::Path, text: &str) -> Option<String> {
    if file.ends_with("Tauri.toml") {
        let doc = text.parse::<toml::Table>().ok()?;
        let build = doc.get("build")?;
        return build
            .get("frontendDist")
            .or_else(|| build.get("distDir"))?
            .as_str()
            .map(str::to_owned);
    }
    if file.ends_with("tauri.conf.json5") {
        use syntax::*;
        let src = format!("({text})");
        let tree = codegraph_parser::parse(std::path::Path::new("config.ts"), &src).ok()??;
        let mut dist = None;
        walk(tree.root_node(), |n| {
            if n.kind() == "pair"
                && field(&src, n, "key").is_some_and(|k| {
                    matches!(k.trim_matches(['\'', '"']), "frontendDist" | "distDir")
                })
                && n.parent()
                    .and_then(|p| p.parent())
                    .and_then(|p| field(&src, p, "key"))
                    .is_some_and(|k| k.trim_matches(['\'', '"']) == "build")
                && let Some(v) = n
                    .child_by_field_name("value")
                    .filter(|v| v.kind() == "string")
            {
                dist = Some(raw(&src, v).trim_matches(['\'', '"']).to_owned());
            }
        });
        return dist;
    }
    let doc: serde_json::Value = serde_json::from_str(text).ok()?;
    let build = doc.get("build")?;
    build
        .get("frontendDist")
        .or_else(|| build.get("distDir"))?
        .as_str()
        .map(str::to_owned)
}

pub fn config(
    file: &std::path::Path,
    package: Option<(&str, &[String])>,
    read: impl FnOnce() -> Option<String>,
    out: &mut Vec<Fact>,
) {
    let Some(base) = file.parent() else { return };
    let site = || Site {
        file: file.to_owned(),
        line: 1,
        column: 1,
        utf16_offset: 0,
    };
    if let Some((name, deps)) = package
        && !name.is_empty()
    {
        out.push(Fact {
            file_site: site(),
            mechanism: RULE.id,
            name: name.replace('-', "_"),
            kind: Kind::Package(deps.iter().map(|d| d.replace('-', "_")).collect()),
        });
    }
    let fallback = || {
        if base.ends_with("src-tauri") {
            base.parent().unwrap_or(base)
        } else {
            base
        }
    };
    let ui = if CONFIGS.iter().any(|name| file.ends_with(name)) {
        read()
            .and_then(|t| distribution(file, &t))
            .and_then(|v| frontend_root(base, &v))
            .unwrap_or_else(|| fallback().to_owned())
    } else if file.ends_with("Cargo.toml")
        && package.is_some_and(|(_, deps)| deps.iter().any(|d| d == "tauri"))
    {
        fallback().to_owned()
    } else {
        return;
    };
    out.push(Fact {
        file_site: site(),
        mechanism: RULE.id,
        name: String::new(),
        kind: Kind::Scope(ui),
    });
}

#[test]
fn scope_parsers_reject_external_paths_and_accept_nested_layouts() {
    use std::path::Path;
    for (file, source) in [
        (
            "tauri.conf.json5",
            "{build:{frontendDist:'../client/dist',},}",
        ),
        ("Tauri.toml", "[build]\nfrontendDist='../client/dist'"),
        (
            "tauri.conf.json",
            r#"{"build":{"distDir":"../client/dist"}}"#,
        ),
    ] {
        let dist = distribution(Path::new(file), source).unwrap();
        assert_eq!(
            frontend_root(Path::new("host"), &dist).unwrap(),
            Path::new("client")
        );
    }
    for value in ["../../escape/dist", "/tmp/other", "https://example.com"] {
        assert!(frontend_root(Path::new("host"), value).is_none());
    }
}
