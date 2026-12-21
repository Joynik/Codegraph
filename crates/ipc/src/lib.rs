use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use tree_sitter::Node;
#[derive(Serialize, Deserialize, Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub struct Site {
    pub file: PathBuf,
    pub line: usize,
    pub column: usize,
    pub utf16_offset: usize,
}
impl Site {
    pub fn at(file: &Path, text: &str, node: Node) -> Self {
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
pub enum Kind {
    Invoke(String),
    Command,
    Scope(PathBuf),
    Package(Vec<String>),
    Generated,
    Forward(String),
    Routed(String, String),
    Register(String),
}
#[derive(Serialize, Deserialize, Clone)]
pub struct Fact {
    pub file_site: Site,
    pub name: String,
    pub mechanism: u16,
    pub kind: Kind,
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

#[derive(Serialize, Deserialize)]
pub struct Link {
    pub mechanism: u16,
    pub edge: Edge,
}
impl std::ops::Deref for Link {
    type Target = Edge;
    fn deref(&self) -> &Edge {
        &self.edge
    }
}

use std::collections::BTreeSet;
/// A bridge selects its own languages, source extensions and linking algorithm.
pub struct Rule {
    pub id: u16,
    pub version: u16,
    pub languages: &'static [&'static str],
    pub extensions: &'static [&'static str],
    pub extract: fn(&Path, &str, Node, &mut Vec<Fact>),
    pub link: fn(&[&Fact], &BTreeSet<PathBuf>) -> Vec<Edge>,
}
pub fn collect(
    lang: &str,
    rules: &[Rule],
    path: &Path,
    text: &str,
    root: Node,
    out: &mut Vec<Fact>,
) {
    let Some(ext) = path.extension().and_then(|s| s.to_str()) else {
        return;
    };
    for rule in rules {
        if rule.languages.contains(&lang) && rule.extensions.contains(&ext) {
            (rule.extract)(path, text, root, out)
        }
    }
}
pub fn resolve(rules: &[Rule], facts: &[Fact], apps: &BTreeSet<PathBuf>) -> Vec<Link> {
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
