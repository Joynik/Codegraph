#[cfg(any(feature = "rust-lsp", test))]
use super::*;
pub(crate) use codegraph_cli::Adapter;
// A successful empty response is final. Only unavailability or a missing
// operation permits advancing to another candidate.
#[cfg(any(feature = "rust-lsp", test))]
pub(crate) fn select<T, U>(ordered: &[T], mut connect: impl FnMut(&T) -> Result<U>) -> Result<U> {
    let mut last = anyhow::anyhow!("no compatible server");
    for id in ordered {
        match connect(id) {
            Ok(server) => return Ok(server),
            Err(error) => last = error,
        }
    }
    Err(last)
}
#[cfg(feature = "rust-lsp")]
pub(crate) fn connect<T>(
    args: &crate::Args,
    root: &Path,
    identity: Option<u64>,
    attempt: impl FnOnce() -> Result<T>,
) -> Result<T> {
    if args.policy("rust") == crate::analysis::Policy::Legacy || args.no_index || identity.is_none()
    {
        return attempt();
    }
    let dir = codegraph::Index::cache_dir(args.root.as_deref().unwrap_or(root))?;
    codegraph_rust_lsp::connect(
        &dir,
        root,
        identity,
        args.timeout,
        crate::workspace::dependency_stamp(root, "rust"),
        attempt,
        |e| crate::logging::error("semantic_index", e),
    )
}
#[test]
fn selection_stops_at_first_capable_server_even_for_empty_results() {
    let mut tried = Vec::new();
    let answer = select(&["absent", "unsupported", "second", "unused"], |id| {
        tried.push(*id);
        match *id {
            "absent" => bail!("not found"),
            "unsupported" => bail!("no definition provider"),
            _ => Ok(Vec::<String>::new()),
        }
    });
    assert_eq!(tried, ["absent", "unsupported", "second"]);
    assert!(answer.unwrap().is_empty());
}
