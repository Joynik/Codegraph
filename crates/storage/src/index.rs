//! A filter can reject a file, never establish a symbol or a relationship.
use super::*;
mod codec;
mod delta;
mod retention;
mod structure;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    hash::{Hash, Hasher},
    io::{BufWriter, Seek, Write},
    os::unix::{
        fs::{MetadataExt, OpenOptionsExt},
        process::CommandExt,
    },
    process::{Command, Stdio},
};
use xxhash_rust::xxh3::Xxh3;

const WIDTH: usize = 2048;
const VERSION: u32 = 78;

// Stream serialization into the atomic temporary file. Hash only bytes
// successfully written, outside the serializer's small writes.
struct CheckedWriter<'a> {
    file: &'a mut fs::File,
    hash: Xxh3,
}
impl Write for CheckedWriter<'_> {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        let written = self.file.write(bytes)?;
        self.hash.write(&bytes[..written]);
        Ok(written)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.file.flush()
    }
}
fn digest(value: impl Hash) -> u64 {
    let mut hash = Xxh3::new();
    value.hash(&mut hash);
    hash.finish()
}
// Any substring must have all of its three-byte windows in the containing file.
// A short name has no windows and passes every filter. Collisions only add candidates.
fn bits(bytes: &[u8]) -> impl Iterator<Item = usize> + '_ {
    bytes.windows(3).map(|w| {
        let triple = u32::from_le_bytes([w[0], w[1], w[2], 0]);
        (triple.wrapping_mul(2_654_435_761) >> (32 - (WIDTH * 8).ilog2())) as usize
    })
}
#[derive(Serialize, Deserialize, PartialEq, Eq)]
struct Snapshot {
    root: PathBuf,
    head: Option<String>,
    files: BTreeMap<PathBuf, u64>,
    configs: Stamps,
    apps: BTreeSet<PathBuf>,
}
type Stamps = BTreeMap<PathBuf, u64>;
impl Snapshot {
    fn isolated<G: Backend>(root: &Path) -> Result<Self> {
        let (files, configs, apps) = Self::sources::<G>(root, false)?;
        ensure!(
            files.len() + configs.len() <= 50000,
            "too many files for safe mode"
        );
        let mut total = 0;
        for name in files.keys().chain(configs.keys()) {
            let path = root.join(name);
            let size = path.metadata()?.len();
            ensure!(
                size <= 8 * 1024 * 1024 && path.canonicalize()? == path,
                "unsafe or oversized input"
            );
            total += size;
            ensure!(total <= 128 * 1024 * 1024, "safe input budget exceeded");
        }
        Ok(Self {
            root: root.into(),
            head: None,
            files,
            configs,
            apps,
        })
    }
    fn read<G: Backend>(root: &Path) -> Result<Self> {
        let head = root
            .ancestors()
            .any(|p| p.join(".git").exists())
            .then(|| {
                Command::new("git")
                    .args(["rev-parse", "--verify", "HEAD"])
                    .current_dir(root)
                    .output()
                    .ok()
                    .filter(|o| o.status.success())
                    .and_then(|o| String::from_utf8(o.stdout).ok())
                    .map(|s| s.trim().to_owned())
            })
            .flatten();
        let (files, configs, apps) = Self::sources::<G>(root, true)?;
        Ok(Self {
            root: root.to_owned(),
            head,
            files,
            configs,
            apps,
        })
    }
    fn sources<G: Backend>(
        root: &Path,
        configured: bool,
    ) -> Result<(Stamps, Stamps, BTreeSet<PathBuf>)> {
        let collect = |(files, configs): &mut (Stamps, Stamps), p: &Path| -> Result<()> {
            let relative = p.strip_prefix(root)?;
            let source_file = language(p).is_some();
            let dest = if source_file {
                files
            } else if G::configuration(relative) {
                configs
            } else {
                return Ok(());
            };
            let Some(m) = source::optional(p.metadata()) else {
                return Ok(());
            };
            let stamp = digest((
                source::limit(),
                source::budget(),
                syntax::timeout_ms(),
                m.ino(),
                m.len(),
                m.modified()?,
                m.ctime(),
                m.ctime_nsec(),
            ));
            dest.insert(relative.to_owned(), stamp);
            Ok(())
        };
        let mut apps = BTreeSet::new();
        let (excluded, mut parts) = discovery::walk_snapshot(root, configured, &mut apps, collect)?;
        let mut stamps = parts.pop().unwrap_or_default();
        for (mut files, mut configs) in parts {
            stamps.0.append(&mut files);
            stamps.1.append(&mut configs);
        }
        let apps = apps
            .iter()
            .map(|p| p.strip_prefix(root).map(Path::to_owned))
            .collect::<Result<_, _>>()?;
        let github = root.join(".github");
        let workflows = github.join("workflows");
        if !excluded.matches(&workflows, true)
            && github.symlink_metadata().is_ok_and(|m| m.is_dir())
            && workflows.symlink_metadata().is_ok_and(|m| m.is_dir())
        {
            for entry in source::optional(fs::read_dir(workflows))
                .into_iter()
                .flatten()
            {
                let Some(entry) = source::optional(entry) else {
                    continue;
                };
                if source::optional(entry.file_type()).is_some_and(|t| t.is_file())
                    && !excluded.matches(&entry.path(), false)
                    && G::configuration(entry.path().strip_prefix(root)?)
                {
                    collect(&mut stamps, &entry.path())?;
                }
            }
        }
        // Native provider selection is scoped to the calling thread.
        let (files, mut configs) = stamps;
        // Isolated snapshots must never follow package paths outside the input budget.
        if configured {
            for (path, stamp) in &mut configs {
                *stamp = G::manifest_stamp(root, path, *stamp);
                *stamp = native::manifest_stamp(root, &root.join(path), *stamp);
            }
        }
        Ok((files, configs, apps))
    }
}
#[derive(Serialize, Deserialize)]
struct Header {
    #[serde(skip)]
    derived: BTreeSet<PathBuf>,
    analyzers: Vec<(String, String)>,
    rules: Vec<(u16, u16)>,
    version: u32,
    incomplete: bool,
    skipped: BTreeSet<PathBuf>,
    deferred: BTreeSet<PathBuf>,
    snapshot: Snapshot,
    facts: Vec<bridges::Fact>,
    edges: Vec<bridges::Link>,
}
#[derive(Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Generation(FileId, Option<FileId>);
#[derive(Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
struct FileId(u64, u64, i64, i64);
impl From<&fs::Metadata> for FileId {
    fn from(m: &fs::Metadata) -> Self {
        Self(m.ino(), m.len(), m.ctime(), m.ctime_nsec())
    }
}
type EdgeMap = std::collections::HashMap<PathBuf, std::collections::HashMap<String, Vec<usize>>>;
#[derive(Default)]
struct EdgeLookup {
    incoming: EdgeMap,
    outgoing: EdgeMap,
    sites: std::collections::HashMap<String, usize>,
}
pub struct Index<G> {
    lookup: std::sync::OnceLock<EdgeLookup>,
    stale_native: bool,
    publication: Generation,
    checksum: u64,
    revision: u32,
    resolved_overlay: bool,
    changes: BTreeMap<PathBuf, graph::Module>,
    incomplete: bool,
    skipped: BTreeSet<PathBuf>,
    deferred: BTreeSet<PathBuf>,
    facts: Vec<bridges::Fact>,
    pub edges: Vec<bridges::Link>,
    snapshot: Snapshot,
    data: Vec<u8>,
    offset: usize,
    graph: std::sync::OnceLock<G>,
    building: std::sync::Mutex<()>,
}
fn temporary_path(root: &Path) -> PathBuf {
    std::env::temp_dir().join(format!(
        "codegraph-index-v{VERSION}-{:016x}",
        xxhash_rust::xxh3::xxh3_64(root.as_os_str().as_encoded_bytes())
    ))
}
fn cache_path(root: &Path) -> Result<PathBuf> {
    let state = root.join(".codegraph");
    let path = if state.try_exists()? {
        private_dir(&state)?;
        state.join("cache")
    } else {
        temporary_path(root)
    };
    Ok(path)
}
pub fn directory(root: &Path) -> Result<PathBuf> {
    let path = cache_path(root)?;
    private_dir(&path)?;
    Ok(path)
}
fn graph_dir(root: &Path) -> Result<PathBuf> {
    let mut dir = directory(root)?;
    if let Some(key) = native::key(root) {
        dir.push(format!("native-{key:016x}"));
        private_dir(&dir)?;
    }
    Ok(dir)
}
fn private_dir(path: &Path) -> Result<()> {
    codegraph_project::private_dir(path).context("unsafe index directory")
}
impl<G: Backend> Index<G> {
    fn links(&self) -> &EdgeLookup {
        self.lookup.get_or_init(|| {
            let mut map = EdgeLookup::default();
            for (n, e) in self.edges.iter().enumerate() {
                map.incoming
                    .entry(e.backend.file.clone())
                    .or_default()
                    .entry(e.command.clone())
                    .or_default()
                    .push(n);
                map.outgoing
                    .entry(e.frontend.file.clone())
                    .or_default()
                    .entry(e.caller.clone())
                    .or_default()
                    .push(n);
                map.sites.entry(e.frontend.location()).or_insert(n);
            }
            map
        })
    }
    pub fn bridge_at(&self, site: &str) -> Option<&bridges::Link> {
        self.edges.get(*self.links().sites.get(site)?)
    }
    pub fn bridge_edges(
        &self,
        file: &Path,
        name: &str,
        outgoing: bool,
    ) -> impl Iterator<Item = &bridges::Link> {
        let links = self.links();
        let map = if outgoing {
            &links.outgoing
        } else {
            &links.incoming
        };
        map.get(file)
            .and_then(|names| names.get(name))
            .into_iter()
            .flatten()
            .map(|&idx| &self.edges[idx])
    }
    pub fn skipped(&self) -> &BTreeSet<PathBuf> {
        &self.skipped
    }
    /// Inputs outside synchronized document contents that can change name resolution.
    pub fn semantic_scope(&self, lang: &str) -> u64 {
        let mut hash = Xxh3::new();
        VERSION.hash(&mut hash);
        G::analyzer_versions().hash(&mut hash);
        for path in self.sources().filter(|path| language(path) == Some(lang)) {
            path.hash(&mut hash);
        }
        digest((
            hash.finish(),
            &self.snapshot.configs,
            &self.snapshot.apps,
            &self.skipped,
        ))
    }
    pub fn semantic_key(&self, lang: &str) -> u64 {
        let mut hash = Xxh3::new();
        for (path, stamp) in &self.snapshot.files {
            if language(path) == Some(lang) || G::resources(lang) && language(path).is_some() {
                (
                    path,
                    self.skipped.contains(path),
                    if language(path) == Some(lang) {
                        Some(stamp)
                    } else {
                        None
                    },
                )
                    .hash(&mut hash);
            }
        }
        digest((
            VERSION,
            G::analyzer_versions(),
            &self.snapshot.root,
            hash.finish(),
            &self.snapshot.configs,
            &self.snapshot.apps,
        ))
    }
    pub fn generation(root: &Path) -> Result<Generation> {
        let meta = graph_dir(root)?.join("sources").symlink_metadata()?;
        ensure!(meta.is_file(), "invalid publication");
        let changes = graph_dir(root)?
            .join("changes")
            .symlink_metadata()
            .ok()
            .map(|m| (&m).into());
        Ok(Generation((&meta).into(), changes))
    }
    pub fn publication(&self) -> Generation {
        self.publication
    }
    /// A watcher retains at most one published snapshot, including its coverage metadata.
    pub fn watch_cacheable(&self) -> bool {
        self.publication != Generation::default() && self.data.len() <= 96 << 20
    }
    /// Keep filters for lookups but release the redundant encoded graph once decoded.
    pub fn prepare_watch_cache(&mut self) -> Result<()> {
        ensure!(self.watch_cacheable(), "snapshot outside watcher budget");
        self.graph()?;
        self.data
            .truncate(self.offset + self.snapshot.files.len() * WIDTH);
        self.data.shrink_to_fit();
        self.changes.clear();
        Ok(())
    }
    pub fn retainable(&self) -> bool {
        !self.incomplete && self.data.len() <= 32 << 20
    }

    pub fn sources(&self) -> impl Iterator<Item = &Path> {
        self.snapshot.files.keys().map(PathBuf::as_path)
    }
    pub fn indexed_commit(&self) -> Option<&str> {
        self.snapshot.head.as_deref()
    }

    // A worker started before init owns its original lock until its last client leaves.
    pub fn existing_session_dir(root: &Path) -> Result<Option<PathBuf>> {
        let old = temporary_path(root);
        if root.join(".codegraph").is_dir() && old.is_dir() {
            private_dir(&old)?;
            match fs::OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
                .open(old.join("watch-owner"))
            {
                Ok(file) => match file.try_lock() {
                    Err(std::fs::TryLockError::WouldBlock) => return Ok(Some(old)),
                    Err(std::fs::TryLockError::Error(e)) => return Err(e.into()),
                    Ok(()) => file.unlock()?,
                },
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e.into()),
            }
        }
        Self::existing_cache_dir(root)
    }
    pub fn session_dir(root: &Path) -> Result<PathBuf> {
        match Self::existing_session_dir(root)? {
            Some(dir) => Ok(dir),
            None => directory(root),
        }
    }
    pub fn existing_cache_dir(root: &Path) -> Result<Option<PathBuf>> {
        let path = cache_path(root)?;
        if !path.try_exists()? {
            return Ok(None);
        }
        private_dir(&path)?;
        Ok(Some(path))
    }
    pub fn cache_dir(root: &Path) -> Result<PathBuf> {
        directory(root)
    }

    fn load(root: &Path) -> Result<Self> {
        use std::io::Read;
        let file = fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(graph_dir(root)?.join("sources"))?;
        if native::enabled(root) {
            file.lock_shared()?;
        }
        let meta = file.metadata()?;
        ensure!(
            meta.is_file() && meta.len() <= 1024 * 1024 * 1024,
            "invalid index file"
        );
        let mut data = Vec::new();
        data.try_reserve_exact(meta.len() as usize)?;
        file.take(meta.len()).read_to_end(&mut data)?;
        ensure!(data.len() == meta.len() as usize, "short index");
        let (checksum, body) = data.split_at_checked(8).context("missing checksum")?;
        let mut hash = Xxh3::new();
        hash.write(body);
        ensure!(
            checksum == hash.finish().to_le_bytes(),
            "index checksum mismatch"
        );
        let end = body
            .iter()
            .position(|&x| x == b'\n')
            .context("missing header")?;
        let Header {
            derived: _,
            analyzers,
            rules,
            incomplete,
            skipped,
            deferred,
            version,
            snapshot,
            facts,
            edges,
        } = serde_json::from_slice(&body[..end])?;
        ensure!(
            analyzers
                .iter()
                .map(|(name, version)| (name.as_str(), version.as_str()))
                .eq(G::analyzer_versions())
                && rules == G::bridge_versions()
                && version == VERSION
                && snapshot.root == root
                && body.len() - end - 1 > snapshot.files.len() * WIDTH,
            "invalid index layout"
        );
        let mut index = Self {
            checksum: hash.finish(),
            revision: 0,
            resolved_overlay: false,
            changes: Default::default(),
            offset: end + 9,
            publication: Generation((&meta).into(), None),
            incomplete,
            skipped,
            deferred,
            snapshot,
            graph: std::sync::OnceLock::new(),
            building: Default::default(),
            lookup: Default::default(),
            stale_native: false,
            data,
            facts,
            edges,
        };
        index.overlay(&graph_dir(root)?)?;
        Ok(index)
    }
    // Queries that only need file filters or IPC skip decoding the call graph.
    pub fn graph_mut(&mut self) -> Result<&mut G> {
        self.graph()?;
        self.graph.get_mut().context("unavailable graph")
    }
    pub fn graph(&self) -> Result<&G> {
        if let Some(g) = self.graph.get() {
            return Ok(g);
        }
        // Serialize only the cold path. A failed decode leaves the cell retryable.
        let _guard = self.building.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(g) = self.graph.get() {
            return Ok(g);
        }
        let mut g = self.modules()?;
        if !self.resolved_overlay && !self.changes.is_empty() {
            g.link();
        }
        Ok(self.graph.get_or_init(|| g))
    }
    // A registration with no linked frontend still needs a reference check.
    pub fn unresolved_registration(&self, name: &str) -> bool {
        self.facts.iter().any(|f| {
            f.registration() == Some(name)
                && !self.edges.iter().any(|e| e.registration == f.file_site)
        })
    }
    pub fn stale_native(&self) -> bool {
        self.stale_native
    }
    pub fn deferred(&self, file: &Path) -> bool {
        self.deferred.contains(file)
    }
    /// Compare only the manifest. Never refresh or decode a stale graph for diagnostics.
    pub fn changed_inputs(root: &Path) -> Result<Vec<(PathBuf, &'static str)>> {
        let old = Self::load(root)?.snapshot;
        let (files, configs, apps) = Snapshot::sources::<G>(root, true)?;
        let mut changes = Vec::new();
        for (before, after) in [(&old.files, &files), (&old.configs, &configs)] {
            for (file, stamp) in before {
                match after.get(file) {
                    None => changes.push((file.clone(), "removed or excluded")),
                    Some(v) if v != stamp => {
                        changes.push((file.clone(), "input or analysis settings changed"))
                    }
                    _ => {}
                }
            }
            for file in after.keys().filter(|f| !before.contains_key(*f)) {
                changes.push((file.clone(), "added or included"));
            }
        }
        for app in apps.symmetric_difference(&old.apps) {
            changes.push((app.clone(), "application root changed"));
        }
        Ok(changes)
    }
    pub fn current(root: &Path) -> Result<Self> {
        // Check every input while the CLI reads and verifies large snapshots.
        // Keep small projects and missing indexes on the cheap serial path.
        let before = Self::generation(root).ok();
        let (index, (files, configs, apps)) = if matches!(before, Some(Generation(FileId(_, bytes, ..), _)) if bytes >= 4 << 20)
        {
            let inherit = native::inherit();
            std::thread::scope(|scope| -> Result<_> {
                let scan = std::thread::Builder::new().spawn_scoped(scope, move || {
                    let _scope = inherit();
                    Snapshot::sources::<G>(root, true)
                })?;
                let index = Self::load(root)?;
                let stamps = scan
                    .join()
                    .map_err(|_| anyhow::anyhow!("source scan failed"))??;
                ensure!(
                    Some(Self::generation(root)?) == before,
                    "index replaced during validation"
                );
                Ok((index, stamps))
            })?
        } else {
            (Self::load(root)?, Snapshot::sources::<G>(root, true)?)
        };
        if index.incomplete {
            source::warn();
        }
        ensure!(
            index.snapshot.files == files
                && index.snapshot.configs == configs
                && index.snapshot.apps == apps,
            "outdated index"
        );
        Ok(index)
    }
    // Serialize launches before spawning. A writer lock inside the child alone
    // allows every concurrent reader to leave another process waiting for it.
    fn launch_gate(root: &Path) -> Result<fs::File> {
        let file = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(directory(root)?.join("automatic.lock"))?;
        ensure!(file.metadata()?.is_file(), "invalid index launch lock");
        Ok(file)
    }
    /// Give a running syntax worker a short chance to publish optional hints.
    /// The client may itself hold a lock the worker needs.
    pub fn for_hints(root: &Path) -> Option<Self> {
        use std::time::{Duration, Instant};
        let gate = Self::launch_gate(root).ok()?;
        let until = Instant::now() + Duration::from_millis(100);
        loop {
            match gate.try_lock() {
                Ok(()) => break,
                Err(fs::TryLockError::WouldBlock) if Instant::now() < until => {
                    std::thread::sleep(Duration::from_millis(5))
                }
                Err(_) => return None,
            }
        }
        drop(gate);
        Self::current(root).ok()
    }
    pub fn require(root: &Path) -> Result<Self> {
        if let Ok(index) = Self::current(root) {
            return Ok(index);
        }
        if native::enabled(root) {
            if native::dynamic(root) {
                Self::refresh_with_output(root, false)?;
                return Self::current(root);
            }
            let stale = Self::generation(root).is_ok();
            // Queries report stale snapshots through their structured coverage warning.
            if !stale {
                eprintln!("No Native snapshot. Using syntax until codegraph index runs.");
            }
            native::fallback();
            let mut index = Self::require_syntax(root)?;
            index.stale_native = stale;
            return Ok(index);
        }
        Self::require_syntax(root)
    }
    fn require_syntax(root: &Path) -> Result<Self> {
        let gate = Self::launch_gate(root)?;
        gate.lock()?;
        if let Ok(index) = Self::current(root) {
            return Ok(index);
        }
        let worker = std::env::current_exe()?;
        let result = Command::new(worker)
            .stdin(Stdio::from(gate))
            .args(["index", "--syntax-only", "--root"])
            .arg(root)
            .output()
            .context("start codegraph index")?;
        ensure!(
            result.status.success(),
            "index failed: {}",
            String::from_utf8_lossy(&result.stderr)
        );
        Self::current(root)
    }
    pub fn automatic(root: &Path) -> Option<Self> {
        if let Ok(index) = Self::current(root) {
            return Some(index);
        }
        if native::enabled(root) {
            return Self::require(root).ok();
        }
        let gate = Self::launch_gate(root).ok()?;
        gate.try_lock().ok()?;
        let worker = std::env::current_exe().ok()?;
        let mut child = Command::new(worker)
            .args(["index", "--syntax-only", "--root"])
            .arg(root)
            .process_group(0)
            // stdin is unused by syntax indexing. Its inherited file description
            // keeps the lock alive even if the requesting CLI has already exited.
            .stdin(Stdio::from(gate))
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        std::thread::spawn(move || {
            let _ = child.wait();
        });
        None
    }
    pub fn visit(
        &self,
        root: &Path,
        name: &str,
        f: &mut impl FnMut(&Path) -> Result<()>,
    ) -> Result<()> {
        let mask: Vec<_> = bits(name.as_bytes()).collect();
        for (path, filter) in self
            .snapshot
            .files
            .keys()
            .zip(self.data[self.offset..].as_chunks::<WIDTH>().0)
        {
            if !mask.iter().all(|&b| filter[b / 8] & (1 << (b % 8)) != 0) {
                continue;
            }
            let full = self.snapshot.root.join(path);
            if full.starts_with(root) {
                f(&full)?
            }
        }
        Ok(())
    }
    pub fn isolated(root: &Path) -> Result<Self> {
        Self::in_memory(root, Snapshot::isolated::<G>(root)?, true)
    }
    /// Nonblocking fallback for trusted queries. Honor project and global discovery rules.
    pub fn configured(root: &Path) -> Result<Self> {
        Self::in_memory(root, Snapshot::read::<G>(root)?, false)
    }
    fn in_memory(root: &Path, snapshot: Snapshot, isolated: bool) -> Result<Self> {
        let (header, data, graph, _) = Self::build(root, snapshot, None, isolated)?;
        Ok(Self {
            snapshot: header.snapshot,
            incomplete: header.incomplete,
            skipped: header.skipped,
            deferred: header.deferred,
            facts: header.facts,
            edges: header.edges,
            data,
            offset: 0,
            publication: Generation::default(),
            checksum: 0,
            revision: 0,
            resolved_overlay: false,
            changes: Default::default(),
            graph: graph.into(),
            building: Default::default(),
            lookup: Default::default(),
            stale_native: false,
        })
    }
    fn build(
        root: &Path,
        snapshot: Snapshot,
        old: Option<&Self>,
        isolated: bool,
    ) -> Result<(Header, Vec<u8>, G, usize)> {
        let mut deferred = BTreeSet::new();
        let mut batch = if !isolated && native::enabled(root) {
            // Reserve bytes in the same order as the host, including non-Native files.
            let mut remaining = source::budget();
            let inputs = snapshot.files.keys().filter(|path| {
                let Ok(meta) = root.join(path).symlink_metadata() else {
                    return false;
                };
                if !meta.is_file() || meta.len() > source::limit() {
                    return false;
                }
                if let Some(left) = remaining.checked_sub(meta.len()) {
                    remaining = left;
                    true
                } else {
                    deferred.insert((*path).clone());
                    false
                }
            });
            native::Batch::run(root, inputs).context(native::Failure)?
        } else {
            native::Batch::default()
        };
        let mut supplied = BTreeSet::new();
        let mut previous = BTreeMap::new();
        if let Some(index) = old {
            for ((path, stamp), filter) in index
                .snapshot
                .files
                .iter()
                .zip(index.data[index.offset..].as_chunks::<WIDTH>().0)
            {
                // An unchanged file skipped only for this build's byte budget can fit now.
                if !index.deferred.contains(path) {
                    previous.insert(path, (stamp, filter));
                }
            }
        }
        let mut graph = G::default();
        let mut facts = Vec::new();
        let mut replaced = Vec::new();
        if let Some(index) = old {
            let modules = index.modules()?;
            for module in modules.into_files() {
                if snapshot.files.get(&module.path) == index.snapshot.files.get(&module.path) {
                    graph.files.push(module);
                } else if G::has_dependency_cache(&module) {
                    replaced.push(module);
                }
            }
            for fact in &index.facts {
                let file = &fact.file_site.file;
                if snapshot.files.contains_key(file)
                    && snapshot.files.get(file) == index.snapshot.files.get(file)
                {
                    facts.push(fact.clone())
                }
            }
        }
        let mut filters = Vec::with_capacity(snapshot.files.len() * WIDTH);
        let mut updated = 0;
        let mut skipped = BTreeSet::new();
        let mut remaining = source::budget();
        let provided = !batch.modules.is_empty();
        let mut cache = provided
            .then(|| structure::Cache::open::<G>(root))
            .flatten();
        let mut misses = 0usize;
        let mut slots: Vec<_> = std::iter::repeat_with(|| None)
            .take(snapshot.files.len())
            .collect();
        structure::dispatch::<G>(provided && slots.len() >= 24, |submit| {
            for ((path, stamp), slot) in snapshot.files.iter().zip(&mut slots) {
                if let Some((_, filter)) = previous.get(path).filter(|(s, _)| *s == stamp) {
                    if old.is_some_and(|i| i.skipped.contains(path)) {
                        skipped.insert(path.clone());
                    }
                    filters.extend_from_slice(*filter);
                    continue;
                }
                let mut filter = [0u8; WIDTH];
                if deferred.contains(path) {
                    source::warn();
                    skipped.insert(path.clone());
                    filters.extend_from_slice(&filter);
                    continue;
                }
                let file = root.join(path);
                if isolated {
                    ensure!(
                        file.canonicalize()? == file && file.metadata()?.len() <= 8 * 1024 * 1024,
                        "unsafe or oversized source"
                    );
                }
                let Some(text) = source::optional(source::read(root, &file).and_then(|s| {
                    remaining = remaining.checked_sub(s.len() as u64).with_context(|| {
                        deferred.insert(path.clone());
                        "index input budget exceeded"
                    })?;
                    Ok(s)
                })) else {
                    skipped.insert(path.clone());
                    filters.extend_from_slice(&filter);
                    continue;
                };
                let has_provider = batch
                    .validate_names(path, *stamp, &text)
                    .context(native::Failure)?;
                if has_provider {
                    supplied.insert(path.clone());
                }
                for bit in bits(text.as_bytes()) {
                    filter[bit / 8] |= 1 << (bit % 8);
                }
                updated += 1;
                filters.extend_from_slice(&filter);
                *slot = cache
                    .as_mut()
                    .and_then(|c| c.take(path, *stamp, has_provider));
                if slot.is_none() {
                    misses += 1;
                    submit(structure::Job {
                        path,
                        stamp: *stamp,
                        text,
                        supplied: has_provider,
                        slot,
                    });
                }
            }
            Ok(())
        })?;
        // Reparse a few changed files rather than rewriting the structural
        // cache on every edit. Each entry remains keyed by its source stamp.
        if let Some(cache) = cache
            && (!native::active("dart") || misses > slots.len() / 8)
        {
            // This optional accelerator is independent of the atomic graph publication.
            let _ = cache.save(&slots);
        }
        let validated = if skipped.is_empty() {
            batch.stage(&snapshot.files)
        } else {
            None
        };
        graph.files.reserve_exact(updated);
        for ((path, stamp), slot) in snapshot.files.iter().zip(slots) {
            if previous.get(path).is_some_and(|(s, _)| *s == stamp) || skipped.contains(path) {
                continue;
            }
            let provider = batch.modules.remove(path);
            if let Some(mut entry) = slot {
                if let Some(m) = provider {
                    entry.module.functions = m.functions;
                    entry.module.conditional_sites = m.conditional_sites;
                    entry.module.links_incomplete |= m.links_incomplete;
                }
                graph.files.push(entry.module);
                facts.extend(entry.facts);
            } else if let Some(m) = provider {
                graph.files.push(m);
            } else {
                skipped.insert(path.clone());
            }
        }

        for file in snapshot.configs.keys() {
            let info = G::config(root, file);
            G::bridge_config(root, file, &info, &mut facts);
            graph.configs.insert(file.clone(), info);
        }
        let derived = if isolated {
            BTreeSet::new()
        } else {
            G::dependencies(root, &mut graph, &snapshot.configs, replaced)
        };
        let current = if isolated {
            Snapshot::isolated::<G>(root)?
        } else {
            Snapshot::read::<G>(root)?
        };
        ensure!(snapshot == current, "sources changed during indexing");
        if let Some(commit) = validated {
            commit();
        }
        batch.link(&mut graph, &supplied);
        let edges = G::link_bridges(&facts, &snapshot.apps);
        Ok((
            Header {
                derived,
                analyzers: G::analyzer_versions()
                    .into_iter()
                    .map(|(n, v)| (n.into(), v.into()))
                    .collect(),
                rules: G::bridge_versions(),
                version: VERSION,
                incomplete: !skipped.is_empty(),
                skipped,
                deferred,
                snapshot,
                facts,
                edges,
            },
            filters,
            graph,
            updated,
        ))
    }
    pub fn refresh(root: &Path) -> Result<()> {
        Self::refresh_with_output(root, true)
    }
    pub fn refresh_with_output(root: &Path, verbose: bool) -> Result<()> {
        Self::refresh_count(root, verbose).map(|_| ())
    }
    /// None indicates no new publication. Deletion-only changes may reparse zero files.
    pub fn refresh_count(root: &Path, verbose: bool) -> Result<Option<usize>> {
        Self::refresh_providers(root, verbose, false)
    }
    /// An explicit dependency refresh must bypass even a source-identical snapshot.
    pub fn refresh_providers(root: &Path, verbose: bool, force: bool) -> Result<Option<usize>> {
        Self::refresh_summary(root, verbose, force).map(|(count, _)| count)
    }
    pub fn refresh_summary(
        root: &Path,
        verbose: bool,
        force: bool,
    ) -> Result<(Option<usize>, usize)> {
        Self::refresh_tracking(root, verbose, force, None)
    }
    /// Compare the snapshots already under the writer lock. A second scan
    /// could observe edits from the next generation.
    pub fn refresh_tracking(
        root: &Path,
        verbose: bool,
        force: bool,
        mut activity: Option<&mut BTreeSet<String>>,
    ) -> Result<(Option<usize>, usize)> {
        match Self::refresh_selected(root, verbose, force, activity.as_deref_mut()) {
            Err(e) if native::enabled(root) && e.is::<native::Failure>() => {
                if e.is::<native::Interrupted>() {
                    return Err(e);
                }
                native::report(root, &e);
                eprintln!(
                    "{e:#}. Using syntax. Run codegraph doctor --check on a trusted project."
                );
                native::fallback();
                Self::refresh_selected(root, verbose, false, activity)
            }
            result => result,
        }
    }
    fn refresh_selected(
        root: &Path,
        verbose: bool,
        force: bool,
        activity: Option<&mut BTreeSet<String>>,
    ) -> Result<(Option<usize>, usize)> {
        let dir = graph_dir(root)?;
        let lock = fs::File::open(&dir)?;
        lock.lock()?;
        let old = Self::load(root).ok();
        let snapshot = Snapshot::read::<G>(root)?;
        if !force && old.as_ref().is_some_and(|o| o.snapshot == snapshot) {
            if let Some(old) = &old
                && old.incomplete
            {
                source::warn();
            }
            if verbose {
                println!("current files={} updated=0", snapshot.files.len());
            }
            return Ok((None, old.as_ref().map_or(0, |i| i.skipped.len())));
        }
        // Absolute native IDs must be regenerated together after insertions/deletions.
        // Provider-owned IDs require a fresh validation pass, even when only
        // changed output modules will be published.
        let reuse = old.as_ref().filter(|_| !native::enabled(root));
        let (header, filters, graph, updated) = match Self::build(root, snapshot, reuse, false) {
            Err(e) if e.to_string() == "sources changed during indexing" => {
                Self::build(root, Snapshot::read::<G>(root)?, reuse, false)?
            }
            other => other?,
        };
        let delta_bytes = if let Some(old) = old
            .as_ref()
            .filter(|_| !native::enabled(root) || native::active("dart"))
        {
            old.publish_changes(&dir, &header, &filters, &graph)?
        } else {
            None
        };
        if let (Some(activity), Some(old)) = (activity, &old) {
            let before = &old.snapshot.files;
            let after = &header.snapshot.files;
            for path in after
                .iter()
                .filter(|(path, stamp)| before.get(*path) != Some(*stamp))
                .map(|(path, _)| path)
                .chain(before.keys().filter(|path| !after.contains_key(*path)))
            {
                if let Some(lang) = language(path)
                    && !activity.contains(lang)
                {
                    activity.insert(lang.to_owned());
                }
            }
        }
        drop(old);
        let snapshot = &header.snapshot;
        let bytes = if let Some(bytes) = delta_bytes {
            bytes
        } else {
            let mut file = tempfile::NamedTempFile::new_in(&dir)?;
            file.write_all(&[0; 8])?;
            let checksum = {
                let mut writer = BufWriter::with_capacity(
                    65536,
                    CheckedWriter {
                        file: file.as_file_mut(),
                        hash: Xxh3::new(),
                    },
                );
                serde_json::to_writer(&mut writer, &header)?;
                writer.write_all(b"\n")?;
                writer.write_all(&filters)?;
                drop(filters);
                codec::write(&mut writer, &graph)?;
                writer.flush()?;
                writer.get_ref().hash.finish()
            };
            let bytes = file.stream_position()?;
            ensure!(bytes <= 1024 * 1024 * 1024, "index exceeds 1 GiB");
            file.rewind()?;
            file.write_all(&checksum.to_le_bytes())?;
            file.persist(dir.join("sources"))?;
            if let Err(e) = fs::remove_file(dir.join("changes"))
                && e.kind() != std::io::ErrorKind::NotFound
            {
                return Err(e.into());
            }
            bytes
        };
        if native::enabled(root) {
            retention::prune(&dir);
        }
        if !verbose {
            return Ok((Some(updated), header.skipped.len()));
        }
        let configs = snapshot.configs.len();
        let mut pairs = std::collections::HashSet::new();
        let mut calls = 0;
        let mut callbacks = 0;
        for (from, f) in graph.definitions() {
            for site in &f.calls {
                if let Some(to) = site.to {
                    if site.callback {
                        callbacks += 1;
                    } else {
                        calls += 1;
                        pairs.insert((from, to));
                    }
                }
            }
        }
        println!(
            "ready files={} updated={} bytes={} git={} symbols={} calls={calls} pairs={} callbacks={callbacks} configs={configs}",
            snapshot.files.len(),
            updated,
            bytes,
            snapshot.head.as_deref().unwrap_or("none"),
            graph.definitions().count(),
            pairs.len()
        );
        Ok((Some(updated), header.skipped.len()))
    }
}
