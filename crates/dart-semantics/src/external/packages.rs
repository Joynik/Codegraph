//! Local package_config v2 inputs. No pub invocation, network or SDK process.
mod snapshot;
use codegraph_project::source;
use snapshot::Snapshot;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    hash::{DefaultHasher, Hash, Hasher},
    path::{Path, PathBuf},
};
use url::Url;

pub(super) struct Packages {
    pub name: String,
    roots: BTreeMap<String, PathBuf>,
}

fn dependencies(text: &str) -> BTreeSet<&str> {
    let mut section = false;
    let mut names = BTreeSet::new();
    for line in text.lines() {
        let line = line.split('#').next().unwrap_or("").trim_end();
        if line.is_empty() {
            continue;
        }
        if !line.starts_with(' ') {
            section = matches!(
                line,
                "dependencies:" | "dev_dependencies:" | "dependency_overrides:"
            );
        } else if section
            && let Some((name, _)) = line.strip_prefix("  ").and_then(|v| v.split_once(':'))
            && !name.starts_with(' ')
        {
            names.insert(name.trim_matches(['\'', '"']));
        }
    }
    names
}

impl Packages {
    pub fn load(root: &Path, manifest: &Path, h: &mut DefaultHasher) -> Option<Self> {
        let dir = root.join(manifest.parent()?);
        let text = source::read(root, &root.join(manifest)).ok()?;
        let name = package_name(&text)?;
        let allowed = dependencies(&text);
        let path = dir
            .ancestors()
            .take_while(|p| p.starts_with(root))
            .map(|p| p.join(".dart_tool/package_config.json"))
            .find(|p| p.is_file())?;
        let config = source::read(root, &path).ok()?;
        config.hash(h);
        let data: serde_json::Value = serde_json::from_str(&config).ok()?;
        if data["configVersion"] != 2 {
            return None;
        }
        let base = Url::from_file_path(path).ok()?;
        let mut roots = BTreeMap::new();
        for pkg in data["packages"].as_array()?.iter().take(4096) {
            let Some(key) = pkg["name"].as_str() else {
                continue;
            };
            if key == name
                || !(allowed.contains(key) || (key == "sky_engine" && allowed.contains("flutter")))
                || pkg["packageUri"] != "lib/"
                || !key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
            {
                continue;
            }
            let Some(dir) = pkg["rootUri"]
                .as_str()
                .and_then(|v| base.join(v).ok())
                .filter(|u| u.scheme() == "file" && u.host().is_none())
                .and_then(|u| u.to_file_path().ok()?.canonicalize().ok())
            else {
                continue;
            };
            if roots.len() >= 128 || roots.contains_key(key) {
                return None;
            }
            let spec = dir.join("pubspec.yaml");
            if let Ok(src) = source::read(&dir, &spec)
                && package_name(&src) == Some(key)
            {
                roots.insert(key.to_owned(), dir.join("lib"));
            }
        }
        // Refuse evidence that the same bounded snapshot cannot validate.
        // Some asset-only packages have no lib directory. Recheck these
        // roots on every call without discarding the other package walks.
        let excluded: BTreeSet<_> = roots
            .iter()
            .filter(|(_, dir)| dir.canonicalize().ok().as_ref() != Some(*dir))
            .map(|(key, _)| key.clone())
            .collect();
        if Snapshot::reuse(&roots, &excluded, h) {
            roots.retain(|name, _| !excluded.contains(name));
            return Some(Self {
                name: name.into(),
                roots,
            });
        }
        let mut snapshot = Snapshot::new(&roots, &excluded, h);
        let count = roots.len() - excluded.len();
        let mut budget = 16384;
        roots.retain(|name, dir| {
            (name.as_str(), dir.as_path()).hash(h);
            !excluded.contains(name) && stamp_dir(dir, h, &mut budget, 32, &mut snapshot).is_some()
        });
        if roots.len() == count {
            snapshot.publish(h);
        }
        Some(Self {
            name: name.into(),
            roots,
        })
    }
    pub fn read(&self, uri: &str) -> Option<String> {
        let (key, rel) = uri.strip_prefix("package:")?.split_once('/')?;
        let root = self.roots.get(key)?;
        if !rel.ends_with(".dart") || rel.split('/').any(|s| s.is_empty() || s.starts_with('.')) {
            return None;
        }
        source::read(root, &root.join(rel)).ok()
    }
}

fn package_name(text: &str) -> Option<&str> {
    Some(
        text.lines()
            .find_map(|s| s.strip_prefix("name:"))?
            .split('#')
            .next()?
            .trim()
            .trim_matches(['\'', '"']),
    )
}

// Snapshot checks use directory metadata, never a second parse of the SDK.
fn stamp_dir(
    dir: &Path,
    h: &mut DefaultHasher,
    budget: &mut usize,
    depth: usize,
    snapshot: &mut Snapshot,
) -> Option<()> {
    if depth == 0 {
        return None;
    }
    let meta = dir.symlink_metadata().ok()?;
    if !meta.is_dir() {
        return None;
    }
    snapshot.record(dir, &meta);
    let mut entries = Vec::new();
    for entry in fs::read_dir(dir).ok()? {
        *budget = budget.checked_sub(1)?;
        let entry = entry.ok()?;
        entries.push((entry.file_name(), entry));
    }
    entries.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    for (name, entry) in entries {
        let kind = entry.file_type().ok()?;
        if kind.is_dir() {
            name.hash(h);
            stamp_dir(&entry.path(), h, budget, depth - 1, snapshot)?;
        } else if kind.is_file() && entry.path().extension().is_some_and(|e| e == "dart") {
            let meta = entry.metadata().ok()?;
            if !meta.is_file() {
                return None;
            }
            snapshot.record(&entry.path(), &meta);
            use std::os::unix::fs::MetadataExt;
            (
                name,
                meta.len(),
                meta.ino(),
                meta.ctime(),
                meta.ctime_nsec(),
                meta.modified().ok()?,
            )
                .hash(h);
        }
    }
    Some(())
}

pub fn manifest_stamp(root: &Path, file: &Path, stamp: u64) -> u64 {
    if !file.ends_with("pubspec.yaml") {
        return stamp;
    }
    let mut h = DefaultHasher::new();
    Packages::load(root, file, &mut h);
    stamp ^ h.finish()
}
