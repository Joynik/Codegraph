//! Literal compilation inputs and artifact consumers. No command execution.
//! A file can belong to several units without making those units interchangeable.
use codegraph_api::Relation;
use codegraph_languages::language;
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};

#[derive(Clone, Serialize, Deserialize)]
pub struct Fact {
    pub site: (usize, usize),
    pub action: Action,
    pub scope: Scope,
}
#[derive(Clone, Serialize, Deserialize)]
pub enum Scope {
    Project,
    OutputDirectory,
    Binding(usize),
}
impl Scope {
    fn key(&self, file: Option<usize>) -> (u8, Option<usize>, usize) {
        match self {
            Self::Project => (0, None, 0),
            Self::OutputDirectory => (1, None, 0),
            Self::Binding(at) => (2, file, *at),
        }
    }
}
#[derive(Clone, Serialize, Deserialize)]
pub enum Action {
    Compile {
        compiler: String,
        inputs: Vec<PathBuf>,
        output: Option<String>,
    },
    Embed(String),
    Launch(String),
}

pub fn safe(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 512
        && !s.starts_with('-')
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-/+".contains(&b))
        && Path::new(s).components().all(|p| {
            matches!(
                p,
                std::path::Component::Normal(_) | std::path::Component::CurDir
            )
        })
}
pub fn command(words: &[&str]) -> Option<Action> {
    let (tool, args) = words
        .strip_prefix(&["xcrun"])
        .unwrap_or(words)
        .split_first()?;
    let compiler = Path::new(tool).file_name()?.to_str()?;
    let lang = match compiler {
        "swiftc" => "swift",
        "rustc" => "rust",
        "tsc" => "typescript",
        _ => return None,
    };
    let inputs: Vec<_> = args
        .iter()
        .filter(|s| safe(s) && language(Path::new(s)) == Some(lang))
        .map(PathBuf::from)
        .collect();
    if inputs.is_empty() || inputs.len() > 256 {
        return None;
    }
    let output = args
        .windows(2)
        .find(|p| p[0] == "-o" && safe(p[1]))
        .map(|p| p[1].to_owned());
    Some(Action::Compile {
        compiler: compiler.into(),
        inputs,
        output,
    })
}

pub fn script(text: &str) -> Vec<Fact> {
    text.lines()
        .enumerate()
        .filter_map(|(i, line)| {
            let line = line.trim_start();
            if line.len() > 8192 || line.contains([';', '|', '&', '$', '`', '\\']) {
                return None;
            }
            let words: Vec<_> = line
                .split_whitespace()
                .take_while(|s| !s.starts_with('#'))
                .collect();
            Some(Fact {
                site: (i + 1, 1),
                action: command(&words)?,
                scope: Scope::Project,
            })
        })
        .take(256)
        .collect()
}

pub type Units = HashMap<usize, Vec<usize>>;

pub struct Artifact {
    pub file: usize,
    pub line: usize,
    pub kind: &'static str,
    pub name: String,
    pub inputs: Vec<usize>,
}

pub struct Resolution {
    pub units: Units,
    pub artifacts: Vec<Artifact>,
    pub edges: Vec<(Option<usize>, PathBuf, Relation)>,
}
pub fn resolve<'a>(
    sources: impl Iterator<Item = (Option<usize>, &'a PathBuf, &'a Vec<Fact>)>,
    paths: &HashMap<PathBuf, usize>,
    has_config: impl Fn(&Path) -> bool,
    path_of: impl Fn(usize) -> &'a Path,
) -> Resolution {
    let mut units = Units::new();
    let mut edges = vec![];
    let mut artifacts = HashMap::new();
    let mut consumers = vec![];
    let mut linked = vec![];
    let mut inputs_by_edge = vec![];
    for (file, path, facts) in sources.filter(|(_, _, f)| !f.is_empty()) {
        let root = if file.is_some() {
            path.ancestors()
                .skip(1)
                .find(|p| has_config(&p.join("Cargo.toml")))
                .unwrap_or(Path::new(""))
        } else {
            path.parent().unwrap_or(Path::new(""))
        };
        for fact in facts {
            let (line, column) = fact.site;
            let scope = fact.scope.key(file);
            match &fact.action {
                Action::Compile {
                    compiler,
                    inputs,
                    output,
                } => {
                    let Some(ids) = inputs
                        .iter()
                        .map(|p| paths.get(&root.join(p)).copied())
                        .collect::<Option<Vec<_>>>()
                    else {
                        continue;
                    };
                    let unit = edges.len();
                    let symbol = output.as_deref().unwrap_or(compiler);
                    for id in ids {
                        inputs_by_edge.push(id);
                        units.entry(id).or_default().push(unit);
                        edges.push((
                            file,
                            path.clone(),
                            Relation {
                                kind: "compiles".into(),
                                symbol: symbol.into(),
                                detail: format!("{compiler} {}", path_of(id).display()),
                                line,
                                column,
                            },
                        ));
                    }
                    if let Some(name) = output {
                        artifacts
                            .entry((root, scope, name))
                            .and_modify(|v| *v = None)
                            .or_insert(Some((unit, edges.len())));
                    }
                }
                Action::Embed(name) | Action::Launch(name) => {
                    let kind = if matches!(fact.action, Action::Embed(_)) {
                        "embeds"
                    } else {
                        "launches"
                    };
                    consumers.push((file, path, root, scope, name, kind, line, column));
                }
            }
        }
    }
    for (file, path, root, scope, name, kind, line, column) in consumers {
        if let Some(Some((start, end))) = artifacts.get(&(root, scope, name)) {
            if let Some(file) = file {
                linked.push(Artifact {
                    file,
                    line,
                    kind,
                    name: name.clone(),
                    inputs: inputs_by_edge[*start..*end].to_vec(),
                });
            }
            for i in *start..*end {
                let detail = edges[i].2.detail.clone();
                edges.push((
                    file,
                    path.clone(),
                    Relation {
                        kind: kind.into(),
                        symbol: name.clone(),
                        detail,
                        line,
                        column,
                    },
                ));
            }
        }
    }
    Resolution {
        units,
        artifacts: linked,
        edges,
    }
}
