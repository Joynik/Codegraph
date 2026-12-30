//! Reuse one complete package walk. Directory times detect additions and
//! renames, but never suffice for edits to the contents of an existing file.
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    hash::{DefaultHasher, Hasher},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

static LAST: Mutex<Option<Arc<Snapshot>>> = Mutex::new(None);

pub(super) struct Snapshot {
    roots: BTreeMap<String, PathBuf>,
    excluded: BTreeSet<String>,
    seed: u64,
    result: DefaultHasher,
    entries: Vec<(PathBuf, Stamp)>,
}

#[derive(PartialEq)]
struct Stamp {
    device: u64,
    inode: u64,
    size: u64,
    changed: (i64, i64),
    modified: (i64, i64),
    mode: u32,
}

impl From<&fs::Metadata> for Stamp {
    fn from(m: &fs::Metadata) -> Self {
        Self {
            device: m.dev(),
            inode: m.ino(),
            size: m.len(),
            changed: (m.ctime(), m.ctime_nsec()),
            modified: (m.mtime(), m.mtime_nsec()),
            mode: m.mode(),
        }
    }
}

impl Snapshot {
    pub(super) fn new(
        roots: &BTreeMap<String, PathBuf>,
        excluded: &BTreeSet<String>,
        hash: &DefaultHasher,
    ) -> Self {
        Self {
            roots: roots.clone(),
            excluded: excluded.clone(),
            seed: hash.finish(),
            result: hash.clone(),
            entries: Vec::new(),
        }
    }

    pub(super) fn record(&mut self, path: &Path, meta: &fs::Metadata) {
        self.entries.push((path.to_owned(), Stamp::from(meta)));
    }

    pub(super) fn publish(mut self, hash: &DefaultHasher) {
        if self.entries.len() >= 128
            && let Ok(mut slot) = LAST.lock()
        {
            self.result = hash.clone();
            *slot = Some(Arc::new(self));
        }
    }

    pub(super) fn reuse(
        roots: &BTreeMap<String, PathBuf>,
        excluded: &BTreeSet<String>,
        hash: &mut DefaultHasher,
    ) -> bool {
        let Some(snapshot) = LAST.lock().ok().and_then(|slot| slot.clone()) else {
            return false;
        };
        if snapshot.seed != hash.finish()
            || &snapshot.roots != roots
            || &snapshot.excluded != excluded
        {
            return false;
        }
        // Check every path, without holding a process-wide lock during I/O.
        let current = |entries: &[(PathBuf, Stamp)]| {
            entries.iter().all(|(path, old)| {
                path.symlink_metadata()
                    .is_ok_and(|m| Stamp::from(&m) == *old)
            })
        };
        let entries = &snapshot.entries;
        let valid = if entries.len() < 1024 {
            current(entries)
        } else {
            std::thread::scope(|scope| {
                let mut parts = entries.chunks(entries.len().div_ceil(4));
                let first = parts.next().unwrap_or_default();
                let tasks = parts
                    .map(|part| {
                        std::thread::Builder::new().spawn_scoped(scope, move || current(part))
                    })
                    .collect::<Vec<_>>();
                tasks.into_iter().fold(current(first), |ok, task| {
                    task.is_ok_and(|t| t.join().unwrap_or(false)) && ok
                })
            })
        };
        if valid {
            *hash = snapshot.result.clone();
        }
        valid
    }
}
