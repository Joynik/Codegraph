//! Run once, watch explicitly, or follow the lifetime of a reusable LSP session.

use codegraph::Index;
use notify::{RecursiveMode, Watcher};
use std::{io::Read, path::Path, sync::mpsc, thread, time::Duration};

fn relevant(root: &Path, path: &Path) -> bool {
    let Ok(relative) = path.strip_prefix(root) else {
        return true;
    };
    if relative.starts_with(".github/workflows") {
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
        return Index::refresh(root);
    }
    let (tx, rx) = mpsc::sync_channel(1);
    if options.follow_session {
        // The parent owns the only write end. EOF also covers abrupt termination.
        let stop = tx.clone();
        thread::spawn(move || {
            let _ = std::io::stdin().read(&mut [0]);
            let _ = stop.send(false);
        });
    }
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
        eprintln!("Native notifications unavailable ({e}), checking source metadata every 2s");
    }
    Index::refresh(root)?;
    loop {
        if watcher.is_ok() {
            if !matches!(rx.recv(), Ok(true)) {
                break;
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
        if let Err(e) = Index::refresh(root) {
            eprintln!("refresh: {e:#}");
        }
    }
    Ok(())
}
