//! Configuration records store paths and import mappings, never raw configuration bodies.
use super::*;
use crate::syntax::{parse, raw};
use rust::package::Manifest;
use tree_sitter::Node;

pub fn build_script(path: &Path) -> bool {
    matches!(
        path.file_name().and_then(|s| s.to_str()),
        Some("Makefile" | "build.sh" | "build.bash" | "build.zsh")
    )
}
pub fn supported(path: &Path) -> bool {
    let name = path.file_name().and_then(|p| p.to_str()).unwrap_or("");
    build_script(path)
        || matches!(
            name,
            "project.yml"
                | "pubspec.yaml"
                | "project.pbxproj"
                | "Cargo.toml"
                | "pyproject.toml"
                | "ty.toml"
                | "uv.lock"
                | "poetry.lock"
                | "pdm.lock"
                | "Pipfile.lock"
                | "Pipfile"
                | "requirements-dev.txt"
                | "constraints.txt"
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
        )
        || name.ends_with(".config.json")
        || name.ends_with(".config.toml")
        || name.starts_with("tsconfig.") && name.ends_with(".json")
        || path.starts_with(".github/workflows")
            && (name.ends_with(".yml") || name.ends_with(".yaml"))
}
pub fn is_ts(file: &Path) -> bool {
    file.file_name()
        .and_then(|s| s.to_str())
        .is_some_and(|s| s == "jsconfig.json" || s.starts_with("tsconfig.") && s.ends_with(".json"))
}
#[derive(Serialize, Deserialize, Default)]
pub struct ConfigFile {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) commands: Vec<compilation::Fact>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub build_links: Vec<Relation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) dart_package: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) targets: Vec<targets::Build>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) package: Option<rust::package::Package>,
    aliases: BTreeMap<String, Vec<String>>,
    base: Option<String>,
    parents: Vec<String>,
    has_paths: bool,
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
    pub fn read(path: &Path) -> Option<Self> {
        if build_script(path) {
            let text = crate::source::read(path.parent()?, path).ok()?;
            return Some(Self {
                commands: compilation::script(&text),
                ..Self::default()
            });
        }
        if path.ends_with("pubspec.yaml") {
            let text = crate::source::read(path.parent()?, path).ok()?;
            let name = text
                .lines()
                .find_map(|l| l.strip_prefix("name:"))?
                .split('#')
                .next()?
                .trim()
                .trim_matches(['\'', '"']);
            return (!name.is_empty()
                && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'))
            .then(|| Self {
                dart_package: Some(name.into()),
                ..Self::default()
            });
        }
        if path.ends_with("project.yml") || path.ends_with("project.pbxproj") {
            let text = crate::source::read(path.parent()?, path).ok()?;
            return Some(Self {
                targets: targets::read(path, &text),
                ..Self::default()
            });
        }
        if path.ends_with("Cargo.toml") {
            return Some(Self {
                package: rust::package::Package::read(path),
                ..Self::default()
            });
        }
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
        let parents = match property(object, &text, "extends") {
            None => vec![],
            Some(v) if v.kind() == "array" => {
                let mut cursor = v.walk();
                v.named_children(&mut cursor)
                    .filter(|n| n.kind() != "comment")
                    .map(|n| string(n, &text))
                    .collect::<Option<Vec<_>>>()?
            }
            Some(v) => vec![string(v, &text)?],
        };
        let options = property(object, &text, "compilerOptions");
        let base = options
            .and_then(|o| property(o, &text, "baseUrl"))
            .and_then(|v| string(v, &text));
        let Some(paths) = options.and_then(|o| property(o, &text, "paths")) else {
            return Some(Self {
                parents,
                base,
                ..Self::default()
            });
        };
        if paths.kind() != "object" {
            return None;
        }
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
            commands: vec![],
            build_links: vec![],
            dart_package: None,
            package: None,
            targets: vec![],
            aliases,
            parents,
            has_paths: true,
            base,
            sites,
        })
    }
    pub fn mappings(&self) -> impl Iterator<Item = (&str, usize, usize)> {
        self.sites.iter().map(|(k, &(l, c))| (k.as_str(), l, c))
    }
    fn expand(&self, config: &Path, base: &str, source: &str) -> Option<PathBuf> {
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
        if base.starts_with('/') || target.starts_with('/') {
            return None;
        }
        let mapped = target.replacen('*', capture.unwrap_or_default(), 1);
        import_path(config, &format!("./{base}/{mapped}"))
    }
}

#[derive(Default)]
struct Inherited<'a> {
    paths: Option<(&'a Path, &'a ConfigFile)>,
    base: Option<(&'a Path, &'a str)>,
}
impl Graph {
    fn inherit<'a>(
        &'a self,
        file: &Path,
        stack: &mut Vec<PathBuf>,
        budget: &mut usize,
    ) -> Option<Inherited<'a>> {
        *budget = budget.checked_sub(1)?;
        if stack.len() >= 32 || stack.iter().any(|p| p == file) {
            return None;
        }
        let (file, entry) = self.configs.get_key_value(file)?;
        let mut result = Inherited::default();
        stack.push(file.clone());
        for parent in &entry.parents {
            let Some(mut path) = import_path(file, parent) else {
                continue;
            };
            if !path.ends_with("tsconfig.json") && path.extension().is_none_or(|e| e != "json") {
                path.set_file_name(format!("{}.json", path.file_name()?.to_str()?));
            }
            let Some(inherited) = self.inherit(&path, stack, budget) else {
                continue;
            };
            result.base = inherited.base.or(result.base);
            result.paths = inherited.paths.or(result.paths);
        }
        stack.pop();
        if let Some(base) = &entry.base {
            result.base = Some((file, base))
        }
        if entry.has_paths {
            result.paths = Some((file, entry))
        }
        Some(result)
    }
    pub(super) fn mapped(&self, file: &Path, source: &str) -> Option<PathBuf> {
        for dir in file.parent()?.ancestors() {
            for name in ["tsconfig.json", "jsconfig.json", "tsconfig.app.json"] {
                let config = dir.join(name);
                if self.configs.contains_key(&config) {
                    let options = self.inherit(&config, &mut Vec::new(), &mut 128)?;
                    let (origin, paths) = options.paths?;
                    let (base_file, base) = options.base.unwrap_or((origin, "."));
                    return paths.expand(base_file, base, source);
                }
            }
        }
        None
    }
}
