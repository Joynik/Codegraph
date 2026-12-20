//! Explicit, disposable Native call evidence. The worker never writes the shared index.
use super::*;
use codegraph_api::NATIVE_PROTOCOL;
use std::os::unix::fs::MetadataExt;
fn profile(base: &Path, bin: &Path, index: &Index) -> Result<u64> {
    let m = bin.metadata()?;
    ensure!(m.is_file(), "invalid Native worker");
    let mut h = xxhash_rust::xxh3::Xxh3::new();
    (
        codegraph_rust_native_adapter::VERSION,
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
    let Some((roots, input)) = codegraph_rust_native_adapter::prepare(
        base,
        workspace::grouped(base, args)?,
        index.graph()?,
    )?
    else {
        return Ok(());
    };
    drop(index);
    let layer = codegraph_rust_native_adapter::analyze(
        bin,
        base,
        &roots,
        input,
        args.index_timeout,
        key,
        settings,
    )?;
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
