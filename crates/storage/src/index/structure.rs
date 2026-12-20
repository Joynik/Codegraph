//! Process independent files after the provider exits. The reader owns all byte
//! budgets and the publisher consumes results in the original snapshot order.
use super::*;
use std::sync::{Arc, Mutex, mpsc::sync_channel};
use std::thread;

#[derive(Serialize, Deserialize)]
pub(super) struct Entry {
    stamp: u64,
    supplied: bool,
    pub module: graph::Module,
    pub facts: Vec<bridges::Fact>,
}

pub(super) struct Job<'a> {
    pub path: &'a Path,
    pub stamp: u64,
    pub text: String,
    pub supplied: bool,
    pub slot: &'a mut Option<Box<Entry>>,
}

impl Job<'_> {
    fn run<G: Backend>(self) {
        let Self {
            path,
            text,
            stamp,
            supplied,
            slot,
        } = self;
        let Some(Some((tree, recovery))) = source::optional(syntax::parse_report(path, &text))
        else {
            return;
        };
        let mut facts = Vec::new();
        G::collect_bridge(path, &text, tree.root_node(), &mut facts);
        let module = if supplied {
            // Keep provider-owned definitions and snapshot-local IDs out of the cache.
            let mut m = graph::Module {
                path: path.to_owned(),
                ..Default::default()
            };
            G::supplement(&mut m, &text, tree.root_node());
            m
        } else {
            let sites = facts
                .iter()
                .filter(|f| f.registration().is_some())
                .map(|f| (f.file_site.line, f.file_site.column))
                .collect();
            G::extract(path, &text, tree.root_node(), &sites, recovery)
        };
        *slot = Some(Box::new(Entry {
            stamp,
            supplied,
            module,
            facts,
        }));
    }
}

/// At most four active trees and one queued text. Do not retain a worker pool
/// in the watcher. Fall back to the calling thread if spawning is unavailable.
pub(super) fn dispatch<'a, G: Backend>(
    parallel: bool,
    produce: impl FnOnce(&mut dyn FnMut(Job<'a>)) -> Result<()>,
) -> Result<()> {
    let count = if parallel {
        thread::available_parallelism().map_or(1, |n| n.get().min(4))
    } else {
        1
    };
    if count < 2 {
        return produce(&mut |job| job.run::<G>());
    }
    let (tx, rx) = sync_channel::<Job<'a>>(1);
    let rx = Arc::new(Mutex::new(rx));
    thread::scope(|scope| {
        let mut started = 0;
        for _ in 0..count {
            let worker = thread::Builder::new()
                .name("structure".into())
                .stack_size(4 * 1024 * 1024);
            let rx = Arc::clone(&rx);
            if worker
                .spawn_scoped(scope, move || {
                    loop {
                        let next = rx.lock().expect("file queue").recv();
                        let Ok(job) = next else { break };
                        job.run::<G>();
                    }
                })
                .is_err()
            {
                break;
            }
            started += 1;
        }
        // Only workers retain the receiver. A failed pool must unblock the sender.
        drop(rx);
        let result = produce(&mut |job| {
            if started == 0 {
                job.run::<G>()
            } else if let Err(err) = tx.send(job) {
                err.0.run::<G>();
            }
        });
        drop(tx);
        result
    })
}

// Native snapshots must rebuild all call targets. Only reuse local facts
// captured before graph linking. Cache loss, corruption and version changes
// are ordinary misses. A cache never substitutes for reading the input.
const MAX: u64 = 64 * 1024 * 1024;
pub(super) struct Cache {
    file: PathBuf,
    key: u64,
    entries: BTreeMap<PathBuf, Box<Entry>>,
}
impl Cache {
    pub fn open<G: Backend>(root: &Path) -> Option<Self> {
        let file = graph_dir(root).ok()?.join("structure");
        let key = digest((
            1u32,
            VERSION,
            root,
            G::analyzer_versions(),
            G::bridge_versions(),
        ));
        let entries = Self::load(&file, key).unwrap_or_default();
        Some(Self { file, key, entries })
    }
    fn load(path: &Path, key: u64) -> Option<BTreeMap<PathBuf, Box<Entry>>> {
        use std::io::Read;
        let f = fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(path)
            .ok()?;
        let meta = f.metadata().ok()?;
        if !meta.is_file() || meta.len() > MAX {
            return None;
        }
        let mut bytes = Vec::with_capacity(meta.len() as usize);
        f.take(MAX + 1).read_to_end(&mut bytes).ok()?;
        let (header, data) = bytes.split_at_checked(16)?;
        if header[..8] != key.to_le_bytes()
            || header[8..] != xxhash_rust::xxh3::xxh3_64(data).to_le_bytes()
        {
            return None;
        }
        let entries: Vec<Entry> = serde_json::from_slice(data).ok()?;
        Some(
            entries
                .into_iter()
                .map(|entry| (entry.module.path.clone(), Box::new(entry)))
                .collect(),
        )
    }
    pub fn take(&mut self, path: &Path, stamp: u64, supplied: bool) -> Option<Box<Entry>> {
        self.entries
            .remove(path)
            .filter(|e| e.stamp == stamp && e.supplied == supplied)
    }
    pub fn save(self, slots: &[Option<Box<Entry>>]) -> Result<()> {
        use serde::ser::Serializer;
        let mut file =
            tempfile::NamedTempFile::new_in(self.file.parent().context("cache directory")?)?;
        file.write_all(&self.key.to_le_bytes())?;
        file.write_all(&[0; 8])?;
        let mut writer = BufWriter::with_capacity(
            65536,
            Limited {
                output: CheckedWriter {
                    file: file.as_file_mut(),
                    hash: Xxh3::new(),
                },
                remaining: MAX as usize - 16,
            },
        );
        let entries = slots.iter().flatten().filter(|e| !e.module.incomplete);
        (&mut serde_json::Serializer::new(&mut writer)).collect_seq(entries)?;
        writer.flush()?;
        let sum = writer.get_ref().output.hash.finish();
        drop(writer);
        file.rewind()?;
        file.write_all(&self.key.to_le_bytes())?;
        file.write_all(&sum.to_le_bytes())?;
        file.persist(self.file)?;
        Ok(())
    }
}

struct Limited<'a> {
    output: CheckedWriter<'a>,
    remaining: usize,
}
impl Write for Limited<'_> {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        if bytes.len() > self.remaining {
            return Err(std::io::Error::other("structural cache size limit"));
        }
        let n = self.output.write(bytes)?;
        self.remaining -= n;
        Ok(n)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.output.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cache_is_local_to_a_source_stamp_provider_and_schema() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("structure");
        let path = PathBuf::from("example.src");
        let cache = || Cache {
            file: file.clone(),
            key: 7,
            entries: Cache::load(&file, 7).unwrap_or_default(),
        };
        let entry = Entry {
            stamp: 11,
            supplied: true,
            module: graph::Module {
                path: path.clone(),
                children: vec!["child".into()],
                ..Default::default()
            },
            facts: vec![],
        };
        cache().save(&[Some(Box::new(entry))]).unwrap();
        assert_eq!(
            cache().take(&path, 11, true).unwrap().module.children,
            ["child"]
        );
        assert!(cache().take(&path, 12, true).is_none());
        assert!(cache().take(&path, 11, false).is_none());
        assert!(Cache::load(&file, 8).is_none());
        let mut data = fs::read(&file).unwrap();
        data[17] ^= 1;
        fs::write(&file, data).unwrap();
        assert!(Cache::load(&file, 7).is_none());
        fs::write(&file, b"partial").unwrap();
        assert!(Cache::load(&file, 7).is_none());
    }
}
