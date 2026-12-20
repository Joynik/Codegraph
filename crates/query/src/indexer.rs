//! One-shot indexing and coalesced project notifications.

use codegraph::Index;
use notify::{RecursiveMode, Watcher};
use std::{path::Path, sync::mpsc, time::Duration};

fn relevant(root: &Path, path: &Path) -> bool {
    let Ok(relative) = path.strip_prefix(root) else {
        return true;
    };
    if crate::analysis::LANGUAGES.iter().any(|lang| {
        super::workspace::dependency_files(lang)
            .iter()
            .any(|file| relative.ends_with(file))
    }) || relative.ends_with(".venv/pyvenv.cfg")
        || relative.ends_with(".python-version")
        || relative
            .components()
            .any(|c| c.as_os_str() == "site-packages")
            && relative.components().any(|c| c.as_os_str() == ".venv")
        || relative.ends_with(".gitignore")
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
    let grouped = (!options.syntax_only).then(|| crate::workspace::grouped(root, options));
    if let Some(Ok(roots)) = &grouped {
        crate::swift::prepare_state(root, roots)?;
    }
    let changed = Index::refresh_count(root, !options.events)?;
    let complete =
        grouped.is_none_or(|groups| super::query::semantic::refresh(root, options, groups));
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
        !complete || !native,
    );
    Ok(())
}

// The user settings file lives outside the watched workspace. Check metadata only.
pub(crate) fn settings_stamp() -> Option<(u64, i64, i64)> {
    use std::os::unix::fs::MetadataExt;
    let m = codegraph::global_settings()?.symlink_metadata().ok()?;
    Some((m.ino(), m.ctime(), m.ctime_nsec()))
}

pub(crate) struct Changes {
    settings: Option<(u64, i64, i64)>,
    settings_at: std::time::Instant,
    watcher: Option<notify::RecommendedWatcher>,
    events: mpsc::Receiver<()>,
    last: Option<u64>,
    poll_at: std::time::Instant,
    due: Option<std::time::Instant>,
}
impl Changes {
    pub fn new(root: &Path) -> Self {
        let (tx, events) = mpsc::sync_channel(1);
        let base = root.to_owned();
        let cache = Index::cache_dir(root).ok();
        let watcher = notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
            if res.map_or(true, |e| {
                e.need_rescan()
                    || e.paths.is_empty()
                    || e.paths.iter().any(|p| {
                        cache.as_ref().is_none_or(|dir| !p.starts_with(dir)) && relevant(&base, p)
                    })
            }) {
                let _ = tx.try_send(());
            }
        })
        .and_then(|mut w| {
            w.watch(root, RecursiveMode::Recursive)?;
            Ok(w)
        })
        .map_err(|e| {
            crate::logging::error("watch_fallback", &anyhow::anyhow!(e));
        })
        .ok();
        Self {
            settings: settings_stamp(),
            settings_at: std::time::Instant::now() + Duration::from_secs(2),
            watcher,
            events,
            last: None,
            poll_at: std::time::Instant::now() + Duration::from_secs(2),
            due: None,
        }
    }
    pub fn ready(&mut self, root: &Path, args: &super::Args) -> bool {
        let now = std::time::Instant::now();
        if self.events.try_recv().is_ok() {
            self.due.get_or_insert(now + Duration::from_millis(100));
        }
        if self.due.is_some_and(|t| t <= now) {
            self.due = None;
            return true;
        }
        if now >= self.settings_at {
            self.settings_at = now + Duration::from_secs(2);
            let settings = settings_stamp();
            if self.settings != settings {
                self.settings = settings;
                return true;
            }
        }
        if now >= self.poll_at {
            self.poll_at = now + Duration::from_secs(if self.watcher.is_none() { 2 } else { 60 });
            return poll(root, args, &mut self.last);
        }
        false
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
