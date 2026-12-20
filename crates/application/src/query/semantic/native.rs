//! Explicit, disposable Native call evidence. The worker never writes the shared index.
use super::*;
use codegraph_api::{NATIVE_PROTOCOL, NativeInput, Source};
use std::os::unix::fs::MetadataExt;
fn profile(base: &Path, bin: &Path, index: &Index) -> Result<u64> {
    let m = bin.metadata()?;
    ensure!(m.is_file(), "invalid Native worker");
    let mut h = xxhash_rust::xxh3::Xxh3::new();
    (
        codegraph_native_client::VERSION,
        codegraph_semantic_layer::VERSION,
        NATIVE_PROTOCOL,
        base,
        bin,
        m.dev(),
        m.ino(),
        m.ctime(),
        m.ctime_nsec(),
        workspace::dependency_stamp(base, "rust"),
    )
        .hash(&mut h);
    for path in index
        .graph()?
        .configs
        .keys()
        .filter(|p| p.ends_with("Cargo.toml"))
    {
        if let Some(parent) = path.parent() {
            workspace::dependency_stamp(&base.join(parent), "rust").hash(&mut h);
        }
    }
    workspace::hash_environment(&mut h);
    Ok(h.finish())
}

pub(crate) fn apply(base: &Path, index: &mut Index, bin: &Path) {
    let Ok(settings) = profile(base, bin, index) else {
        return;
    };
    if let Ok(file) = layer_path(base, base, "rust", "native")
        && let Ok(layer) = read(&file)
        && layer.settings == settings
        && layer.key == index.semantic_key("rust")
    {
        overlay(index, "rust", &layer, true);
    }
}

pub(crate) fn index(base: &Path, args: &Args, bin: &Path) -> Result<()> {
    let index = Index::current(base)?;
    let key = index.semantic_key("rust");
    let settings = profile(base, bin, &index)?;
    let file = layer_path(base, base, "rust", "native")?;
    if read(&file).is_ok_and(|l| l.key == key && l.settings == settings) {
        return Ok(());
    }
    let mut roots = vec![base.to_owned()];
    for (root, lang) in workspace::grouped(base, args)? {
        if lang == "rust"
            && root != base
            && root.starts_with(base)
            && root.join("Cargo.toml").is_file()
        {
            roots.push(root)
        }
    }
    let mut sources = Vec::new();
    for m in &index.graph()?.files {
        if language(&m.path) != Some("rust") {
            continue;
        }
        let mut source = Source {
            path: m.path.clone(),
            ..Default::default()
        };
        for f in &m.functions {
            source.defs.push((f.line, f.col));
            source.calls.extend(
                f.calls
                    .iter()
                    .filter(|c| !c.callback)
                    .map(|c| (c.line, c.col)),
            );
        }
        source.defs.sort_unstable();
        sources.push(source);
    }
    if sources.is_empty() {
        return Ok(());
    }
    drop(index);
    let request = NativeInput {
        version: NATIVE_PROTOCOL,
        sources,
    };
    let delta =
        codegraph_native_client::execute(bin, base, &roots, &request, args.index_timeout, LIMIT)?;
    ensure!(
        delta.version == NATIVE_PROTOCOL,
        "incompatible Native protocol"
    );
    let mut layer = Layer {
        key,
        settings,
        partial: Some(vec![]),
        offline: Some(settings),
        ..Default::default()
    };
    let mut seen = HashSet::new();
    for (site, (j, y, x)) in delta.calls {
        let (i, l, c) = site;
        let from = request.sources.get(i).context("invalid Native source")?;
        let to = request
            .sources
            .get(j)
            .context("invalid Native destination")?;
        ensure!(
            seen.insert(site)
                && from.calls.contains(&(l, c))
                && to.defs.binary_search(&(y, x)).is_ok(),
            "invalid Native evidence"
        );
        layer
            .calls
            .push((Point(from.path.clone(), l, c), Point(to.path.clone(), y, x)));
    }
    layer
        .calls
        .sort_unstable_by(|a, b| (&a.0.0, a.0.1, a.0.2).cmp(&(&b.0.0, b.0.1, b.0.2)));
    publish(base, &file, layer, || {
        ensure!(
            {
                let current = Index::current(base)?;
                current.semantic_key("rust") == key && profile(base, bin, &current)? == settings
            },
            "stale Native analysis"
        );
        Ok(())
    })
}
