//! Run once, watch explicitly, or follow the lifetime of a reusable LSP session.

use codegraph::Index;
use notify::{RecursiveMode, Watcher};
use serde_json::json;
use std::{path::Path, sync::mpsc, thread, time::Duration};

fn relevant(root: &Path, path: &Path) -> bool {
    let Ok(relative) = path.strip_prefix(root) else {
        return true;
    };
    if ["rust", "typescript"].iter().any(|lang| {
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
    if options.syntax_only || options.follow_session {
        return false;
    }
    let current = super::query::semantic::poll_key(root, options, &index);
    let changed = *previous != current;
    *previous = current;
    changed
}

pub fn run(root: &Path, options: &super::Args) -> anyhow::Result<()> {
    if !options.watch {
        let changed = Index::refresh_count(root, !options.events)?;
        let complete = super::query::semantic::refresh(root, options, None);
        options.indexed(false, Some(changed.unwrap_or_default()), !complete);
        return Ok(());
    }
    let (tx, rx) = mpsc::sync_channel(1);
    let (shutdown, hold) = mpsc::channel::<()>();
    let _session = if options.follow_session {
        let owner = super::session::watch_file(root, "watch-owner")?;
        owner.try_lock()?;
        let clients = super::session::watch_file(root, "watch-clients")?;
        let stop = tx.clone();
        // Hold the final exclusive lease until the owner lock is dropped.
        thread::spawn(move || {
            while let Err(std::fs::TryLockError::WouldBlock) = clients.try_lock() {
                thread::sleep(Duration::from_millis(100));
            }
            let _ = stop.send(false);
            let _ = hold.recv();
        });
        Some(owner)
    } else {
        // The LSP client installs process-wide cancellation handlers. Also wake
        // the watcher while no RPC is outstanding, including after server exit.
        let mut signals =
            signal_hook::iterator::Signals::new([libc::SIGINT, libc::SIGTERM, libc::SIGHUP])?;
        let stop = tx.clone();
        thread::spawn(move || {
            if signals.forever().next().is_some() {
                let _ = stop.send(false);
            }
        });
        None
    };
    let base = root.to_owned();
    let events = tx.clone();
    let watcher = notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
        if res.map_or(true, |e| {
            e.need_rescan() || e.paths.is_empty() || e.paths.iter().any(|p| relevant(&base, p))
        }) {
            let _ = events.try_send(true);
        }
    })
    .and_then(|mut watcher| {
        watcher.watch(root, RecursiveMode::Recursive)?;
        Ok(watcher)
    });
    if let Err(e) = &watcher {
        crate::logging::error("watch_fallback", &anyhow::anyhow!("watcher unavailable"));
        eprintln!("Native notifications unavailable ({e}), checking source metadata every 2s");
    }
    let changed = Index::refresh_count(root, !options.events)?;
    let mut last_poll = None;
    if watcher.is_err() {
        poll(root, options, &mut last_poll);
    }
    let mut servers = super::query::semantic::WatchServers::default();
    let mut complete = super::query::semantic::refresh(root, options, Some(&servers));
    options.indexed(false, Some(changed.unwrap_or_default()), !complete);
    options.watching();
    loop {
        let wait = servers.expire();
        if watcher.is_ok() {
            match rx.recv_timeout(wait) {
                Ok(true) => {}
                Err(mpsc::RecvTimeoutError::Timeout) if wait < Duration::from_secs(60) => continue,
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                _ => break,
            }
            thread::sleep(Duration::from_millis(100));
            if let Ok(false) = rx.try_recv() {
                break;
            }
        } else {
            match rx.recv_timeout(Duration::from_secs(2)) {
                Ok(false) | Err(mpsc::RecvTimeoutError::Disconnected) => break,
                Err(mpsc::RecvTimeoutError::Timeout) if !poll(root, options, &mut last_poll) => {
                    continue;
                }
                _ => {}
            }
        }
        match Index::refresh_count(root, !options.follow_session && !options.events) {
            Err(e) => {
                complete = false;
                crate::logging::error("index_refresh", &e);
                options.progress(
                    "index.failed",
                    &format!("Refresh failed: {e:#}"),
                    json!({"error":format!("{e:#}")}),
                );
            }
            Ok(changed) => {
                let previous = complete;
                complete = super::query::semantic::refresh(root, options, Some(&servers));
                if changed.is_some() || previous != complete {
                    options.indexed(true, changed, !complete);
                }
            }
        }
    }
    drop(servers);
    drop(watcher);
    options.progress("watch.stopped", "Watch mode stopped", json!({}));
    drop(_session);
    drop(shutdown);
    Ok(())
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
