//! Rules share the file parser. Only positioned evidence survives publication.
pub mod tauri;
use codegraph_languages::language;
use codegraph_syntax as syntax;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
};
use tree_sitter::Node;
#[derive(Serialize, Deserialize, Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub struct Site {
    pub file: PathBuf,
    pub line: usize,
    pub column: usize,
    pub utf16_offset: usize,
}
impl Site {
    fn at(file: &Path, text: &str, node: Node) -> Self {
        let start = node.start_position();
        Self {
            file: file.to_owned(),
            line: start.row + 1,
            utf16_offset: text[node.start_byte() - start.column..node.start_byte()]
                .encode_utf16()
                .count(),
            column: text[node.start_byte() - start.column..node.start_byte()]
                .chars()
                .count()
                + 1,
        }
    }
    pub fn location(&self) -> String {
        format!("{}:{}:{}", self.file.display(), self.line, self.column)
    }
}

#[derive(Serialize, Deserialize, Clone)]
enum Kind {
    Invoke(String),
    Command,
    Register(String),
}
#[derive(Serialize, Deserialize, Clone)]
pub struct Fact {
    pub file_site: Site,
    name: String,
    mechanism: u16,
    kind: Kind,
}

impl Fact {
    pub fn registration(&self) -> Option<&str> {
        matches!(self.kind, Kind::Register(_)).then_some(&self.name)
    }
}

#[derive(Serialize, Deserialize, Ord, PartialOrd, Eq, PartialEq)]
pub struct Edge {
    pub frontend: Site,
    pub caller: String,
    pub command: String,
    pub backend: Site,
    pub registration: Site,
}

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
#[derive(Serialize, Deserialize)]
pub struct Link {
    pub mechanism: u16,
    edge: Edge,
}
impl std::ops::Deref for Link {
    type Target = Edge;
    fn deref(&self) -> &Edge {
        &self.edge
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
