//! Run once, watch explicitly, or follow the lifetime of a reusable LSP session.

use codegraph::Index;
use notify::{RecursiveMode, Watcher};
use std::{path::Path, sync::mpsc, thread, time::Duration};

fn relevant(root: &Path, path: &Path) -> bool {
    let Ok(relative) = path.strip_prefix(root) else {
        return true;
    };
    if relative.ends_with(".venv/pyvenv.cfg")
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

pub fn run(root: &Path, options: &super::Args) -> anyhow::Result<()> {
    if !options.watch {
        Index::refresh(root)?;
        super::query::semantic::refresh(root, options);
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
    Index::refresh(root)?;
    super::query::semantic::refresh(root, options);
    loop {
        if watcher.is_ok() {
            match rx.recv_timeout(Duration::from_secs(60)) {
                Ok(true) => {}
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
                Err(mpsc::RecvTimeoutError::Timeout) if Index::current(root).is_ok() => continue,
                _ => {}
            }
        }
        if let Err(e) = Index::refresh_with_output(root, !options.follow_session) {
            crate::logging::error("index_refresh", &e);
            eprintln!("refresh: {e:#}");
        } else {
            super::query::semantic::refresh(root, options);
        }
    }
    drop(_session);
    drop(shutdown);
    Ok(())
}
