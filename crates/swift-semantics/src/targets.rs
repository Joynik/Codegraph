use super::*;
pub use codegraph_core::graph::targets::Map;
pub use codegraph_manifests::targets::{Build, Target, xcodegen};
pub fn link(g: &Graph) -> Map {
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
        if let Some(data) = &m.language.swift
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
        let Some(data) = &m.language.swift else {
            continue;
        };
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
