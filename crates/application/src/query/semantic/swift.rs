use super::*;
pub(super) fn capture(index: &Index) -> Option<codegraph_semantic_layer::Layout> {
    if !index.skipped().is_empty() {
        return None;
    }
    codegraph_swift_lsp::snapshot::capture(index.graph().ok()?, index.semantic_scope("swift"))
}

// The monitor checks before starting a replacement server. A stale
// document cache must never be labelled as synchronized by this shortcut.
pub(crate) fn refresh_swift(base: &Path, root: &Path, args: &Args) -> Result<bool> {
    let index = Index::current(base)?;
    let file = path(base, root, "swift")?;
    let Ok(old) = read(&file) else {
        return Ok(false);
    };
    if old.settings != settings(base, root, "swift", args, &index)? {
        return Ok(false);
    }
    let key = index.semantic_key("swift");
    if old.key == key {
        return Ok(true);
    }
    reuse_swift(base, root, args, &index, &old, key, &file)
}

pub(super) fn reuse_swift(
    base: &Path,
    root: &Path,
    args: &Args,
    index: &Index,
    old: &Layer,
    key: u64,
    file: &Path,
) -> Result<bool> {
    let Some(layer) =
        capture(index).and_then(|layout| codegraph_swift_lsp::buffers::rebase(layout, old, key))
    else {
        return Ok(false);
    };
    ensure!(
        Index::current(base)?.semantic_key("swift") == key
            && settings(base, root, "swift", args, index)? == old.settings,
        "changed during Swift coordinate update"
    );
    publish(base, file, layer, || Ok(()))?;
    Ok(true)
}
