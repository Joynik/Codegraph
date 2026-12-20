//! Build targets are data only. No manifest or build tool is executed.
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};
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

pub use codegraph_model::swift::Build;
pub fn read(path: &Path, text: &str) -> Vec<Build> {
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
