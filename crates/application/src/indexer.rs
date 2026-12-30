//! One-shot indexing and coalesced project notifications.

use codegraph::Index;
use std::path::Path;
fn relevant(root: &Path, path: &Path) -> bool {
    let Ok(relative) = path.strip_prefix(root) else {
        return true;
    };
    if crate::analysis::LANGUAGES.iter().any(|lang| {
        super::workspace::dependency_files(lang)
            .iter()
            .any(|file| relative.ends_with(file))
    }) || crate::analysis::LANGUAGES.iter().any(|lang| {
        crate::profiles::policy(lang)
            .watch_input
            .is_some_and(|check| check(relative))
    }) || relative.ends_with(".gitignore")
        || relative == Path::new(".codegraph/config.toml")
        || relative == Path::new(".codegraph/index.toml")
        || relative.starts_with(".github/workflows")
    {
        return true;
    }
    if relative.starts_with(".git") {
        return relative == Path::new(".git")
            || relative == Path::new(".git/HEAD")
            || relative == Path::new(".git/packed-refs")
            || relative.starts_with(".git/refs");
    }
    !relative
        .iter()
        .any(|part| codegraph::skip(&part.to_string_lossy()))
}

fn poll(root: &Path, options: &super::Args, previous: &mut Option<u64>) -> bool {
    let Ok(index) = Index::current(root) else {
        return true;
    };
    if options.syntax_only {
        return false;
    }
    let current = super::query::semantic::poll_key(root, options, &index);
    let changed = *previous != current;
    *previous = current;
    changed
}

pub fn run(root: &Path, options: &super::Args) -> anyhow::Result<()> {
    let grouped = (!options.syntax_only).then(|| crate::workspace::for_servers(root, options));
    #[cfg(feature = "swift-lsp")]
    if let Some(Ok(roots)) = &grouped {
        crate::swift::prepare_state(root, roots)?;
    }
    let selected = codegraph::native::enabled(root);
    let (changed, skipped) = Index::refresh_summary(root, !options.events, options.fetch_deps)?;
    let complete =
        grouped.is_none_or(|groups| super::query::semantic::refresh(root, options, groups));
    #[cfg(not(feature = "rust-native"))]
    let native = options.rust_native.is_none();
    #[cfg(feature = "rust-native")]
    let native = options.rust_native.as_ref().is_none_or(|bin| {
        super::query::semantic::native::index(root, options, bin)
            .inspect_err(|e| {
                crate::logging::error("semantic_index", e);
                eprintln!("Rust Native unavailable, retaining Syntax: {e:#}");
            })
            .is_ok()
    });
    options.indexed(
        false,
        Some(changed.unwrap_or_default()),
        skipped > 0 || !complete || !native || (selected && !codegraph::native::enabled(root)),
    );
    Ok(())
}

pub(crate) fn settings_stamp() -> Option<(u64, i64, i64)> {
    codegraph_watch::settings_stamp(codegraph::global_settings())
}
pub(crate) struct Changes(codegraph_watch::Changes);
impl Changes {
    pub fn new(root: &Path) -> Self {
        Self(codegraph_watch::Changes::new(
            root,
            Index::cache_dir(root).ok(),
            codegraph::global_settings,
            relevant,
            |e| crate::logging::error("watch_fallback", e),
        ))
    }
    pub fn ready(
        &mut self,
        root: &Path,
        args: &super::Args,
        idle: Option<std::time::Duration>,
        expiring: bool,
        dart_only: bool,
    ) -> bool {
        let scan = |last: &mut Option<u64>| poll(root, args, last);
        if dart_only {
            // Keep one watcher tick for bursts and atomic saves.
            self.0
                .ready_after(idle, expiring, std::time::Duration::from_millis(25), scan)
        } else {
            self.0.ready_for_idle(idle, expiring, scan)
        }
    }
}
#[test]
fn poll_and_events_detect_dependency_changes() {
    use clap::Parser;
    let d = tempfile::tempdir().unwrap();
    let root = d.path().canonicalize().unwrap();
    std::fs::write(root.join("lib.rs"), "fn hello(){}").unwrap();
    std::fs::write(root.join("server.toml"), "rust=['/bin/sh']").unwrap();
    let args = super::Args::parse_from([
        "codegraph",
        "index",
        "--config",
        root.join("server.toml").to_str().unwrap(),
    ]);
    std::fs::create_dir(root.join(".codegraph")).unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(
        root.join(".codegraph"),
        std::fs::Permissions::from_mode(0o700),
    )
    .unwrap();
    Index::refresh(&root).unwrap();
    let mut last = None;
    poll(&root, &args, &mut last);
    assert!(!poll(&root, &args, &mut last));
    std::fs::write(root.join("Cargo.lock"), "version = 4").unwrap();
    assert!(poll(&root, &args, &mut last));
    assert!(!poll(&root, &args, &mut last));
    for f in [
        ".cargo/config",
        "node_modules/.modules.yaml",
        "node_modules/.package-lock.json",
    ] {
        assert!(relevant(&root, &root.join(f)));
    }
}
