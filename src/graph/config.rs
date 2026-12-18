//! Configuration records store paths and import mappings, never raw configuration bodies.
use super::*;
use crate::syntax::{parse, raw};
use tree_sitter::Node;

pub fn supported(path: &Path) -> bool {
    let name = path.file_name().and_then(|p| p.to_str()).unwrap_or("");
    matches!(
        name,
        "Cargo.toml"
            | "pyproject.toml"
            | "package.json"
            | "tsconfig.json"
            | "jsconfig.json"
            | "components.json"
            | "knip.json"
            | "tauri.conf.json"
            | "mise.toml"
            | "bunfig.toml"
            | "rustfmt.toml"
            | "ruff.toml"
            | "setup.cfg"
            | "requirements.txt"
            | "Dockerfile"
            | "compose.yaml"
            | "compose.yml"
    ) || name.ends_with(".config.json")
        || name.ends_with(".config.toml")
        || name.starts_with("tsconfig.") && name.ends_with(".json")
        || path.starts_with(".github/workflows")
            && (name.ends_with(".yml") || name.ends_with(".yaml"))
}
#[derive(Serialize, Deserialize, Default)]
pub struct ConfigFile {
    aliases: BTreeMap<String, Vec<String>>,
    base: String,
    sites: BTreeMap<String, (usize, usize)>,
}
fn string(n: Node, text: &str) -> Option<String> {
    serde_json::from_str(raw(text, n)).ok()
}
fn properties<'a>(node: Node<'a>, text: &str) -> Vec<(String, Node<'a>)> {
    let mut cursor = node.walk();
    node.named_children(&mut cursor)
        .filter_map(|pair| {
            Some((
                string(pair.child_by_field_name("key")?, text)?,
                pair.child_by_field_name("value")?,
            ))
        })
        .collect()
}
fn property<'a>(node: Node<'a>, text: &str, key: &str) -> Option<Node<'a>> {
    single(
        properties(node, text)
            .into_iter()
            .filter_map(|(k, v)| (k == key).then_some(v)),
    )
}
impl ConfigFile {
    // Parse JSON with comments and trailing commas using the existing TS grammar.
    pub(crate) fn read(path: &Path) -> Option<Self> {
        let text = format!("({}\n)", crate::source::read(path.parent()?, path).ok()?);
        let tree = parse(Path::new("config.ts"), &text).ok()??;
        let root = tree.root_node();
        if root.has_error() {
            return None;
        }
        let mut object = root;
        while object.kind() != "object" {
            let mut cursor = object.walk();
            object = single(
                object
                    .named_children(&mut cursor)
                    .filter(|n| n.kind() != "comment"),
            )?;
        }
        let options = property(object, &text, "compilerOptions")?;
        let base = match property(options, &text, "baseUrl") {
            Some(v) => string(v, &text)?,
            None => String::from("."),
        };
        let paths = property(options, &text, "paths")?;
        let mut aliases = BTreeMap::new();
        let mut sites = BTreeMap::new();
        for (key, array) in properties(paths, &text) {
            if array.kind() != "array" || aliases.contains_key(&key) {
                return None;
            }
            let mut cursor = array.walk();
            let targets = array
                .named_children(&mut cursor)
                .filter(|n| n.kind() != "comment")
                .map(|n| string(n, &text))
                .collect::<Option<Vec<_>>>()?;
            let id = array.parent()?.child_by_field_name("key")?;
            let (line, col) = super::extract::coordinates(&text, id);
            sites.insert(key.clone(), (line, col - usize::from(line == 1)));
            aliases.insert(key, targets);
        }
        Some(Self {
            aliases,
            base,
            sites,
        })
    }
    pub fn mappings(&self) -> impl Iterator<Item = (&str, usize, usize)> {
        self.sites.iter().map(|(k, &(l, c))| (k.as_str(), l, c))
    }
    fn expand(&self, config: &Path, source: &str) -> Option<PathBuf> {
        let (targets, capture) = if let Some(exact) = self.aliases.get(source) {
            (exact, None)
        } else {
            let mut patterns = self
                .aliases
                .iter()
                .filter_map(|(key, targets)| {
                    let (prefix, suffix) = key.split_once('*')?;
                    let rest = source.strip_prefix(prefix)?.strip_suffix(suffix)?;
                    Some((prefix.len(), targets, Some(rest)))
                })
                .collect::<Vec<_>>();
            patterns.sort_by_key(|v| std::cmp::Reverse(v.0));
            let (length, targets, capture) = *patterns.first()?;
            if patterns.get(1).is_some_and(|v| v.0 == length) {
                return None;
            }
            (targets, capture)
        };
        let [target] = targets.as_slice() else {
            return None;
        };
        if self.base.starts_with('/') || target.starts_with('/') {
            return None;
        }
        let mapped = target.replacen('*', capture.unwrap_or_default(), 1);
        import_path(config, &format!("./{}/{mapped}", self.base))
    }
}
impl Graph {
    pub(super) fn mapped(&self, file: &Path, source: &str) -> Option<PathBuf> {
        for dir in file.parent()?.ancestors() {
            for name in ["tsconfig.json", "jsconfig.json"] {
                let config = dir.join(name);
                if let Some(entry) = self.configs.get(&config) {
                    return entry.expand(&config, source);
                }
            }
        }
        None
    }
}
