//! One bounded overlay per base. No journal replay or in-place writes.
//! File order must remain identical so filter slots never shift.
use super::*;
use std::io::Read;
use xxhash_rust::xxh3::xxh3_64;
const LIMIT: usize = 4 << 20;
#[derive(Serialize, Deserialize)]
struct Change {
    stamp: u64,
    filter: Vec<u8>,
    module: graph::Module,
}
#[derive(Serialize, Deserialize)]
struct Delta {
    base: u64,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    resolved: bool,
    revision: u32,
    changes: BTreeMap<PathBuf, Change>,
    facts: Vec<bridges::Fact>,
}
impl<G: Backend> Index<G> {
    pub(super) fn overlay(&mut self, dir: &Path) -> Result<()> {
        let file = match fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(dir.join("changes"))
        {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e.into()),
        };
        let meta = file.metadata()?;
        ensure!(
            meta.is_file() && meta.len() <= LIMIT as u64,
            "invalid overlay"
        );
        let mut bytes = Vec::new();
        file.take(LIMIT as u64 + 1).read_to_end(&mut bytes)?;
        ensure!(bytes.len() == meta.len() as usize, "short overlay");
        let (checksum, body) = bytes
            .split_at_checked(8)
            .context("missing overlay checksum")?;
        ensure!(
            checksum == xxh3_64(body).to_le_bytes(),
            "overlay checksum mismatch"
        );
        let delta: Delta = serde_json::from_slice(body)?;
        if delta.base != self.checksum {
            return Ok(());
        }
        self.publication.1 = Some((&meta).into());
        self.revision = delta.revision;
        self.resolved_overlay = delta.resolved;
        let mut changes = delta.changes;
        for (n, (path, stamp)) in self.snapshot.files.iter_mut().enumerate() {
            if let Some(c) = changes.remove(path) {
                ensure!(
                    c.module.path == *path && c.filter.len() == WIDTH,
                    "invalid overlay entry"
                );
                *stamp = c.stamp;
                let start = self.offset + n * WIDTH;
                self.data[start..start + WIDTH].copy_from_slice(&c.filter);
                self.changes.insert(path.clone(), c.module);
            }
        }
        ensure!(changes.is_empty(), "unknown overlay file");
        self.facts
            .retain(|f| !self.changes.contains_key(&f.file_site.file));
        self.facts.extend(delta.facts);
        self.edges = G::link_bridges(&self.facts, &self.snapshot.apps);
        Ok(())
    }
    pub(super) fn publish_changes(
        &self,
        dir: &Path,
        h: &Header,
        filters: &[u8],
        graph: &G,
    ) -> Result<Option<u64>> {
        let s = &h.snapshot;
        let resolved = native::active("dart");
        if h.deferred != self.deferred
            || h.skipped != self.skipped
            || self.revision >= 64
            || (!resolved && s.files.len() < 128)
            || s.configs != self.snapshot.configs
            || s.apps != self.snapshot.apps
            || s.head != self.snapshot.head
            || !s.files.keys().eq(self.snapshot.files.keys())
        {
            return Ok(None);
        }
        let affected = if resolved {
            if !h.skipped.is_empty() || !graph.files.iter().map(|m| &m.path).eq(s.files.keys()) {
                return Ok(None);
            }
            let data = &self.data[self.offset + s.files.len() * WIDTH..];
            let Some(paths) = codec::resolved_changes(data, graph)? else {
                return Ok(None);
            };
            paths
        } else {
            BTreeSet::new()
        };
        let mut changes = BTreeMap::new();
        for (n, (path, &stamp)) in s.files.iter().enumerate() {
            if self.snapshot.files.get(path) == Some(&stamp)
                && !self.changes.contains_key(path)
                && !h.derived.contains(path)
                && !affected.contains(path)
            {
                continue;
            }
            if changes.len() >= 64 {
                return Ok(None);
            }
            let Ok(pos) = graph.files.binary_search_by(|m| m.path.cmp(path)) else {
                return Ok(None);
            };
            changes.insert(
                path.clone(),
                Change {
                    stamp,
                    filter: filters[n * WIDTH..(n + 1) * WIDTH].to_vec(),
                    module: graph.files[pos].clone(),
                },
            );
        }
        let facts = h
            .facts
            .iter()
            .filter(|f| changes.contains_key(&f.file_site.file))
            .cloned()
            .collect();
        let delta = Delta {
            base: self.checksum,
            resolved,
            revision: self.revision + 1,
            changes,
            facts,
        };
        let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
        tmp.write_all(&[0; 8])?;
        let hash = {
            let mut writer = BufWriter::new(CheckedWriter {
                file: tmp.as_file_mut(),
                hash: Xxh3::new(),
            });
            serde_json::to_writer(&mut writer, &delta)?;
            writer.flush()?;
            writer.get_ref().hash.finish()
        };
        let bytes = tmp.stream_position()?;
        if bytes > LIMIT as u64 {
            return Ok(None);
        }
        tmp.rewind()?;
        tmp.write_all(&hash.to_le_bytes())?;
        tmp.persist(dir.join("changes"))?;
        Ok(Some(self.data.len() as u64 + bytes))
    }
    pub(super) fn modules(&self) -> Result<G> {
        let mut graph: G =
            codec::read(&self.data[self.offset + self.snapshot.files.len() * WIDTH..])?;
        if !self.changes.is_empty() {
            for module in &mut graph.files {
                if let Some(new) = self.changes.get(&module.path) {
                    module.clone_from(new)
                }
            }
        }
        Ok(graph)
    }
}
