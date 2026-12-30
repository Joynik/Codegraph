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
    last_poll: std::time::Instant,
    poll_interval: Duration,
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
            last_poll: std::time::Instant::now(),
            poll_interval: Duration::from_secs(2),
            due: None,
        }
    }
    pub fn ready(&mut self, poll: impl FnOnce(&mut Option<u64>) -> bool) -> bool {
        self.ready_for_idle(None, false, poll)
    }

    /// Poll before short idle leases expire. On the final check, flush queued
    /// writes without waiting for the debounce window or the next scan.
    pub fn ready_for_idle(
        &mut self,
        idle: Option<Duration>,
        expiring: bool,
        poll: impl FnOnce(&mut Option<u64>) -> bool,
    ) -> bool {
        self.ready_after(idle, expiring, Duration::from_millis(100), poll)
    }

    /// Coalesce a burst from its first event. Subsequent writes must not
    /// postpone a pending refresh, even when the editor keeps saving.
    pub fn ready_after(
        &mut self,
        idle: Option<Duration>,
        expiring: bool,
        delay: Duration,
        poll: impl FnOnce(&mut Option<u64>) -> bool,
    ) -> bool {
        let now = std::time::Instant::now();
        if self.events.try_recv().is_ok() {
            self.due.get_or_insert(now + delay);
        }
        if self.due.is_some_and(|t| expiring || t <= now) {
            self.due = None;
            return true;
        }
        if expiring || now >= self.settings_at {
            self.settings_at = now + Duration::from_secs(2);
            let settings = settings_stamp((self.settings_path)());
            if self.settings != settings {
                self.settings = settings;
                return true;
            }
        }
        let mut interval = self.poll_interval;
        if self.watcher.is_none()
            && let Some(limit) = idle
        {
            interval = interval.min(limit / 2);
        }
        if expiring || now.duration_since(self.last_poll) >= interval {
            self.last_poll = now;
            if self.watcher.is_some() {
                self.poll_interval = Duration::from_secs(60);
            }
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

#[test]
fn fallback_polls_before_short_idle_and_flushes_at_expiry() {
    let (tx, events) = mpsc::sync_channel(1);
    let now = std::time::Instant::now();
    let mut changes = Changes {
        settings_path: || None,
        settings: None,
        settings_at: now + Duration::from_secs(2),
        watcher: None,
        events,
        last: None,
        last_poll: now - Duration::from_millis(600),
        poll_interval: Duration::from_secs(2),
        due: None,
    };
    let idle = Some(Duration::from_secs(1));
    assert!(changes.ready_for_idle(idle, false, |_| true));
    assert!(!changes.ready_for_idle(idle, false, |_| panic!("redundant scan")));
    assert!(changes.ready_for_idle(idle, true, |_| true));
    tx.send(()).unwrap();
    assert!(changes.ready_for_idle(idle, true, |_| panic!("queued write")));
    assert!(changes.due.is_none());
}

#[test]
fn burst_uses_first_event_deadline_and_flushes_once() {
    let (tx, events) = mpsc::sync_channel(1);
    let now = std::time::Instant::now();
    let mut changes = Changes {
        settings_path: || None,
        settings: None,
        settings_at: now + Duration::from_secs(60),
        watcher: None,
        events,
        last: None,
        last_poll: now,
        poll_interval: Duration::from_secs(60),
        due: None,
    };
    let delay = Duration::from_secs(30);
    tx.send(()).unwrap();
    assert!(!changes.ready_after(None, false, delay, |_| panic!("unexpected poll")));
    let deadline = changes.due.unwrap();
    assert!(deadline >= now + delay);
    tx.send(()).unwrap();
    assert!(!changes.ready_after(None, false, delay, |_| panic!("unexpected poll")));
    assert_eq!(changes.due, Some(deadline));
    changes.due = Some(now);
    tx.send(()).unwrap();
    assert!(changes.ready_after(None, false, delay, |_| panic!("unexpected poll")));
    assert!(!changes.ready_after(None, false, delay, |_| panic!("unexpected poll")));
}
