use super::*;
pub(super) use codegraph_bridge_build::*;
use codegraph_core::graph::Graph;
pub(super) fn link(
    g: &mut Graph,
    paths: &HashMap<PathBuf, usize>,
) -> (Units, Vec<interop::Artifact>) {
    let sources = g
        .files
        .iter()
        .enumerate()
        .map(|(i, m)| (Some(i), &m.path, &m.builds))
        .chain(g.configs.iter().map(|(p, c)| (None, p, &c.commands)));
    let Resolution {
        units,
        artifacts: linked,
        edges,
    } = resolve(
        sources,
        paths,
        |p| g.configs.contains_key(p),
        |i| &g.files[i].path,
    );
    for m in &mut g.files {
        m.relations
            .retain(|r| !matches!(r.kind.as_str(), "compiles" | "embeds" | "launches"));
    }
    for config in g.configs.values_mut() {
        config.build_links.clear();
    }
    for (file, path, edge) in edges {
        if let Some(i) = file {
            g.files[i].relations.push(edge)
        } else if let Some(config) = g.configs.get_mut(&path) {
            config.build_links.push(edge)
        }
    }
    (units, linked)
}
