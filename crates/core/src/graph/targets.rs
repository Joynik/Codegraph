//! Build targets are data only. No manifest or build tool is executed.
use super::*;
#[derive(Default)]
pub struct Target<'a> {
    pub name: &'a str,
    pub kind: &'a str,
    pub module: &'a str,
    pub dependencies: Vec<&'a str>,
    pub paths: Vec<&'a str>,
}

// Accept only simple XcodeGen block mappings and literal paths. Never
// interpolate arbitrary project settings into the executable manifest.
pub fn xcodegen(text: &str) -> Vec<Target<'_>> {
    let mut result: Vec<Target> = Vec::new();
    let mut dependencies = false;
    let mut sources = false;
    for line in text
        .lines()
        .skip_while(|l| l.trim_end() != "targets:")
        .skip(1)
    {
        let row = line.split('#').next().unwrap_or("").trim_end();
        if row.is_empty() {
            continue;
        }
        let trimmed = row.trim_start();
        let indent = row.len() - trimmed.len();
        if indent == 0 {
            break;
        }
        if indent == 2 {
            result.push(Target {
                name: trimmed.strip_suffix(':').unwrap_or(""),
                ..Default::default()
            });
            sources = false;
            continue;
        }
        let Some(t) = result.last_mut() else { continue };
        if indent == 4 {
            dependencies = trimmed == "dependencies:";
            sources = trimmed == "sources:";
        }
        fn value(v: &str) -> &str {
            v.trim().trim_matches(['"', '\''])
        }
        if let Some(v) = trimmed.strip_prefix("type:").filter(|_| indent == 4) {
            t.kind = value(v);
        }
        if let Some(v) = trimmed.strip_prefix("PRODUCT_MODULE_NAME:") {
            t.module = value(v);
        }
        if dependencies
            && indent == 6
            && let Some(dep) = trimmed.strip_prefix("- target:")
        {
            t.dependencies.push(value(dep));
        }
        if sources
            && indent == 6
            && let Some(v) = trimmed.strip_prefix("- ")
        {
            t.paths.push(value(v.strip_prefix("path:").unwrap_or(v)));
        }
    }
    result
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub(super) struct Build {
    pub name: String,
    pub roots: Vec<PathBuf>,
    pub dependencies: Vec<String>,
}
pub(super) fn read(path: &Path, text: &str) -> Vec<Build> {
    if path.ends_with("project.pbxproj") {
        return pbx(text);
    }
    let list = xcodegen(text);
    let module = |t: &Target| {
        if t.module.is_empty() {
            t.name.to_owned()
        } else {
            t.module.to_owned()
        }
    };
    list.iter()
        .map(|t| Build {
            name: module(t),
            roots: t.paths.iter().map(PathBuf::from).collect(),
            dependencies: t
                .dependencies
                .iter()
                .map(|d| {
                    list.iter()
                        .find(|p| p.name == *d)
                        .map(module)
                        .unwrap_or_else(|| d.to_string())
                })
                .collect(),
        })
        .collect()
}

// The OpenStep format uses IDs as references between targets, source
// phases, build files and file groups. Ignore settings and shell scripts.
fn pbx(text: &str) -> Vec<Build> {
    let mut words = vec![];
    let mut s = text;
    while !s.is_empty() {
        s = s.trim_start();
        if s.is_empty() {
            break;
        }
        if s.starts_with("//") {
            s = s.split_once('\n').map_or("", |v| v.1);
            continue;
        }
        if s.starts_with("/*") {
            s = s.split_once("*/").map_or("", |v| v.1);
            continue;
        }
        let len = if let Some(q) = s.strip_prefix('"') {
            let mut escape = false;
            let Some(i) = q.find(|ch| {
                let end = ch == '"' && !escape;
                escape = ch == '\\' && !escape;
                end
            }) else {
                return vec![];
            };
            i + 2
        } else {
            s.find(|c: char| c.is_whitespace() || "{}=(),;".contains(c))
                .unwrap_or(s.len())
                .max(1)
        };
        words.push(s[..len].trim_matches('"'));
        s = &s[len..];
    }
    let mut objects = HashMap::new();
    let mut stack = vec![];
    for (i, w) in words.iter().enumerate() {
        if *w == "{" {
            stack.push(i)
        } else if *w == "}"
            && let Some(begin) = stack.pop()
            && begin >= 2
            && stack.len() == 2
        {
            objects.insert(words[begin - 2], &words[begin + 1..i]);
        }
    }
    let get = |id: &str, k: &str| -> Option<&str> {
        let tokens = objects.get(id)?;
        tokens
            .windows(3)
            .find(|w| w[0] == k && w[1] == "=")
            .map(|w| w[2])
    };
    let list = |id: &str, k: &str| -> Vec<&str> {
        let Some(tokens) = objects.get(id) else {
            return vec![];
        };
        let Some(i) = tokens.windows(3).position(|w| w == [k, "=", "("]) else {
            return vec![];
        };
        tokens[i + 3..]
            .iter()
            .copied()
            .take_while(|w| *w != ")")
            .filter(|w| *w != ",")
            .collect()
    };
    let mut parents = HashMap::new();
    for &id in objects
        .keys()
        .filter(|id| get(id, "isa") == Some("PBXGroup"))
    {
        for child in list(id, "children") {
            parents.insert(child, id);
        }
    }
    let path = |mut id| -> Option<PathBuf> {
        let mut parts = vec![get(id, "path")?];
        for _ in 0..48 {
            if get(id, "sourceTree") == Some("SOURCE_ROOT") || !parents.contains_key(id) {
                return Some(parts.into_iter().rev().collect());
            }
            id = parents[id];
            if let Some(p) = get(id, "path") {
                parts.push(p);
            }
        }
        None
    };
    let mut out = vec![];
    for &id in objects
        .keys()
        .filter(|id| get(id, "isa") == Some("PBXNativeTarget"))
    {
        let Some(name) = get(id, "name") else {
            continue;
        };
        let mut roots: Vec<_> = list(id, "fileSystemSynchronizedGroups")
            .into_iter()
            .filter_map(path)
            .collect();
        for phase in list(id, "buildPhases")
            .into_iter()
            .filter(|p| get(p, "isa") == Some("PBXSourcesBuildPhase"))
        {
            roots.extend(
                list(phase, "files")
                    .into_iter()
                    .filter_map(|f| path(get(f, "fileRef")?)),
            );
        }
        let dependencies = list(id, "dependencies")
            .into_iter()
            .filter_map(|d| Some(get(get(d, "target")?, "name")?.to_owned()))
            .collect();
        out.push(Build {
            name: name.into(),
            roots,
            dependencies,
        });
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

#[derive(Default)]
pub(super) struct Map {
    pub units: compilation::Units,
    files: HashMap<usize, usize>,
    builds: Vec<Build>,
    projects: Vec<usize>,
    pub types: HashMap<String, Vec<usize>>,
}
impl Map {
    pub fn visible(&self, from: usize, to: usize, imports: &[String]) -> Option<bool> {
        if let (Some(left), Some(right)) = (self.units.get(&from), self.units.get(&to)) {
            return Some(left.iter().any(|id| right.binary_search(id).is_ok()));
        }
        let a = self.files.get(&from);
        let b = self.files.get(&to);
        match (a, b) {
            (None, None) => None,
            (Some(a), Some(b)) => {
                let dest = &self.builds[*b].name;
                Some(
                    a == b
                        || self.projects[*a] == self.projects[*b]
                            && self.builds[*a].dependencies.contains(dest)
                            && imports.contains(dest),
                )
            }
            _ => Some(false),
        }
    }
}
pub(super) fn link(g: &Graph) -> Map {
    let mut result = Map::default();
    let mut projects = BTreeMap::new();
    for (path, config) in &g.configs {
        if config.targets.is_empty() {
            continue;
        }
        if let Some(dir) = path.parent() {
            if path.ends_with("project.yml") {
                projects.insert(dir, &config.targets);
            } else if let Some(root) = dir.parent() {
                projects.entry(root).or_insert(&config.targets);
            }
        }
    }
    for m in &g.files {
        if let Some(data) = &m.swift
            && !data.targets.is_empty()
            && let Some(root) = m.path.parent()
        {
            projects.insert(root, &data.targets);
        }
    }
    let mut roots = HashMap::new();
    for (root, targets) in projects {
        let offset = result.builds.len();
        for t in targets {
            let idx = result.builds.len();
            result.projects.push(offset);
            result.builds.push(Build {
                name: t.name.clone(),
                dependencies: t.dependencies.clone(),
                roots: vec![],
            });
            for folder in &t.roots {
                if folder.is_absolute()
                    || folder
                        .components()
                        .any(|c| c == std::path::Component::ParentDir)
                {
                    continue;
                }
                roots
                    .entry(root.join(folder))
                    .or_insert_with(Vec::new)
                    .push((root.components().count(), idx));
            }
        }
    }
    for (i, m) in g.files.iter().enumerate() {
        let Some(data) = &m.swift else { continue };
        for name in data.parents.keys() {
            result.types.entry(name.clone()).or_default().push(i)
        }
        let mut best = None;
        for &(rank, id) in m.path.ancestors().filter_map(|p| roots.get(p)).flatten() {
            match best {
                Some((r, _)) if r > rank => {}
                Some((r, v)) if r == rank && v != Some(id) => best = Some((rank, None)),
                _ => best = Some((rank, Some(id))),
            }
        }
        if let Some((_, Some(id))) = best {
            result.files.insert(i, id);
        }
    }
    result
}
