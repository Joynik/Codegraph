use notify::{RecursiveMode, Watcher};
use std::{path::Path, sync::mpsc, time::Duration};

// The user settings file lives outside the watched workspace. Check metadata only.
pub fn settings_stamp(path: Option<std::path::PathBuf>) -> Option<(u64, i64, i64)> {
    use std::os::unix::fs::MetadataExt;
    let m = path?.symlink_metadata().ok()?;
    Some((m.ino(), m.ctime(), m.ctime_nsec()))
}

pub type Settings = fn() -> Option<std::path::PathBuf>;
pub struct Changes {
    settings_path: Settings,
    settings: Option<(u64, i64, i64)>,
    settings_at: std::time::Instant,
    watcher: Option<notify::RecommendedWatcher>,
    events: mpsc::Receiver<()>,
    last: Option<u64>,
    poll_at: std::time::Instant,
    due: Option<std::time::Instant>,
}
impl Changes {
    pub fn new(
        root: &Path,
        cache: Option<std::path::PathBuf>,
        settings_path: Settings,
        relevant: fn(&Path, &Path) -> bool,
        log: fn(&anyhow::Error),
    ) -> Self {
        let (tx, events) = mpsc::sync_channel(1);
        let base = root.to_owned();

        let watcher = notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
            if res.map_or(true, |e| {
                requires_refresh(&e, |p| {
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
            log(&anyhow::anyhow!(e));
        })
        .ok();
        Self {
            settings_path,
            settings: settings_stamp(settings_path()),
            settings_at: std::time::Instant::now() + Duration::from_secs(2),
            watcher,
            events,
            last: None,
            poll_at: std::time::Instant::now() + Duration::from_secs(2),
            due: None,
        }
    }
    pub fn ready(&mut self, poll: impl FnOnce(&mut Option<u64>) -> bool) -> bool {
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
            let settings = settings_stamp((self.settings_path)());
            if self.settings != settings {
                self.settings = settings;
                return true;
            }
        }
        if now >= self.poll_at {
            self.poll_at = now + Duration::from_secs(if self.watcher.is_none() { 2 } else { 60 });
            return poll(&mut self.last);
        }
        false
    }
}

fn requires_refresh(e: &notify::Event, relevant: impl Fn(&Path) -> bool) -> bool {
    use notify::event::{AccessKind, AccessMode, EventKind};
    // Directory walks can emit open events for the watcher itself.
    e.need_rescan()
        || (!matches!(
            e.kind,
            EventKind::Access(
                AccessKind::Open(_) | AccessKind::Read | AccessKind::Close(AccessMode::Read)
            )
        ) && (e.paths.is_empty() || e.paths.iter().any(|p| relevant(p))))
}

#[test]
fn directory_reads_do_not_trigger_refresh_but_writes_and_rescans_do() {
    use notify::{
        Event, EventKind,
        event::{AccessKind::*, AccessMode, Flag},
    };
    let event = |kind| Event::new(EventKind::Access(kind)).add_path("src".into());
    for kind in [Open(AccessMode::Any), Read, Close(AccessMode::Read)] {
        assert!(!requires_refresh(&event(kind), |_| true));
    }
    assert!(requires_refresh(&event(Close(AccessMode::Write)), |_| true));
    assert!(requires_refresh(
        &event(Read).set_flag(Flag::Rescan),
        |_| false
    ));
}
