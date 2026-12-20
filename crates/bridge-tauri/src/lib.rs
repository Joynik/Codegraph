//! Rules share the file parser. Only positioned evidence survives publication.
pub mod tauri;
use codegraph_languages::language;
use codegraph_syntax as syntax;

pub use codegraph_ipc::{Edge, Fact, Kind, Link, Site};
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
};
use tree_sitter::Node;
struct Rule {
    id: u16,
    version: u16,
    languages: &'static [&'static str],
    extensions: &'static [&'static str],
    extract: fn(&Path, &str, Node, &mut Vec<Fact>),
    link: fn(&[&Fact], &BTreeSet<PathBuf>) -> Vec<Edge>,
}
const RULES: &[Rule] = &[tauri::RULE];

pub fn versions() -> Vec<(u16, u16)> {
    RULES.iter().map(|r| (r.id, r.version)).collect()
}
pub fn extract(path: &Path, text: &str, root: Node, out: &mut Vec<Fact>) {
    collect(RULES, path, text, root, out)
}
fn collect(rules: &[Rule], path: &Path, text: &str, root: Node, out: &mut Vec<Fact>) {
    let Some(lang) = language(path) else { return };
    let Some(ext) = path.extension().and_then(|s| s.to_str()) else {
        return;
    };
    for rule in rules {
        if rule.languages.contains(&lang) && rule.extensions.contains(&ext) {
            (rule.extract)(path, text, root, out)
        }
    }
}
pub fn link(facts: &[Fact], apps: &BTreeSet<PathBuf>) -> Vec<Link> {
    resolve(RULES, facts, apps)
}
fn resolve(rules: &[Rule], facts: &[Fact], apps: &BTreeSet<PathBuf>) -> Vec<Link> {
    let mut links = Vec::new();
    for rule in rules {
        let input: Vec<_> = facts.iter().filter(|f| f.mechanism == rule.id).collect();
        links.extend((rule.link)(&input, apps).into_iter().map(|edge| Link {
            mechanism: rule.id,
            edge,
        }));
    }
    links
}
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
    collect(&rules, path, text, tree.root_node(), &mut facts);
    let links = resolve(&rules, &facts, &BTreeSet::new());
    assert_eq!(links.len(), 1);
    assert_eq!(links[0].mechanism, 2);
}

/// Languages whose edits may invalidate this bridge.
pub const INPUTS: &[&str] = &["rust", "typescript"];
