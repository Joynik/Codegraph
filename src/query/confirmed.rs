//! Persist validated call trees, never opaque LSP items (which can be server-local).
//! This cache is optional. A collision, stale entry or unwritable directory is a miss.
use super::*;
use std::{
    hash::{Hash, Hasher},
    io::{Read, Write},
    os::unix::fs::MetadataExt,
};

const SLOTS: u64 = 256;
const LIMIT: usize = 256 * 1024;

fn digest(key: impl Hash) -> u64 {
    let mut h = xxhash_rust::xxh3::Xxh3::new();
    key.hash(&mut h);
    h.finish()
}

fn revision(
    base: &Path,
    root: &Path,
    cmd: &[String],
    explicit: &[PathBuf],
    lang: &str,
) -> Option<u64> {
    let mut hash = xxhash_rust::xxh3::Xxh3::new();
    // Keep the whole source language: a formerly unrelated file can add a
    // caller or alias. Rust impact can also cross into frontend sources.
    for dir in std::iter::once(base).chain((root != base).then_some(root)) {
        let mut stamp = workspace::stamp(dir, explicit).ok()?;
        stamp.files.retain(|p, _| match language(p) {
            None => true,
            Some(other) => {
                other == lang
                    || matches!(
                        (lang, other),
                        ("rust", "typescript") | ("typescript", "rust")
                    )
            }
        });
        stamp.hash(&mut hash);
    }
    workspace::hash_environment(&mut hash);
    let path = std::env::var_os("PATH")?;
    let program = Path::new(cmd.first()?);
    let binary = if program.components().count() > 1 {
        root.join(program)
    } else {
        std::env::split_paths(&path)
            .map(|dir| root.join(dir).join(program))
            .find(|p| {
                p.metadata()
                    .is_ok_and(|m| m.is_file() && m.mode() & 0o111 != 0)
            })?
    };
    let scripts = cmd
        .iter()
        .skip(1)
        .map(|arg| root.join(arg))
        .filter(|p| p.is_file());
    for file in [std::env::current_exe().ok()?, binary]
        .into_iter()
        .chain(scripts)
    {
        let m = file.metadata().ok()?;
        (file, m.dev(), m.ino(), m.len(), m.ctime(), m.ctime_nsec()).hash(&mut hash);
    }
    Some(hash.finish())
}

pub(crate) struct Trees {
    dir: PathBuf,
    signature: u64,
    revision: u64,
    explicit: Vec<PathBuf>,
    lang: String,
}
impl Trees {
    pub fn open(
        base: &Path,
        ws: &workspace::Workspace,
        args: &Args,
        cmd: &[String],
        targets: &[String],
    ) -> Option<Self> {
        if args.no_index
            || args.context > 0
            || args.include_possible
            || !matches!(args.mode, Mode::Impact | Mode::Callers | Mode::Callees)
            || ws.1 == "swift"
            || !ws.0.starts_with(base)
        {
            return None;
        }
        let dir = Index::cache_dir(base).ok()?;
        let explicit = workspace::explicit_files(base, targets);
        let revision = revision(base, &ws.0, cmd, &explicit, &ws.1)?;
        let signature = digest((
            ws,
            cmd,
            args.mode as u8,
            args.depth,
            args.max_results,
            args.tests,
        ));
        Some(Self {
            dir,
            signature,
            revision,
            explicit,
            lang: ws.1.clone(),
        })
    }
    fn slot(&self, target: &str) -> (PathBuf, u64) {
        let slot = digest((self.signature, target));
        (
            self.dir.join(format!("tree-{:02x}", slot % SLOTS)),
            digest((self.revision, slot)),
        )
    }
    pub fn read(&self, target: &str) -> Option<Report> {
        let (path, key) = self.slot(target);
        let mut bytes = Vec::new();
        fs::File::open(path)
            .ok()?
            .take(LIMIT as u64 + 1)
            .read_to_end(&mut bytes)
            .ok()?;
        if bytes.len() > LIMIT {
            return None;
        }
        let (sum, body) = bytes.split_at_checked(8)?;
        if sum != digest((key, body)).to_le_bytes() {
            return None;
        }
        serde_json::from_slice(body).ok()
    }
    pub fn publish(
        &self,
        base: &Path,
        root: &Path,
        cmd: &[String],
        targets: &[String],
        report: &Report,
    ) {
        if report.omitted != 0
            || !report.errors.is_empty()
            || revision(base, root, cmd, &self.explicit, &self.lang) != Some(self.revision)
        {
            return;
        }
        for target in targets {
            let rows: Vec<_> = report
                .rows
                .iter()
                .filter(|r| r.target == *target)
                .cloned()
                .collect();
            if !rows.iter().any(|r| {
                (r.kind.contains('←') || r.kind.contains('→'))
                    && (!r.is_indexed() || r.kind.ends_with("lspgraph"))
            }) || rows.iter().any(|r| {
                split_site(&r.site)
                    .is_some_and(|(p, _)| Path::new(p.trim_start_matches("[test] ")).is_absolute())
            }) {
                continue;
            }
            let mut tree = Report {
                rows,
                ..Report::default()
            };
            if let Some(n) = report.tests.get(target) {
                tree.tests.insert(target.clone(), *n);
            }
            let _ = self.write(target, &tree);
        }
    }
    fn write(&self, target: &str, tree: &Report) -> Result<()> {
        let (path, key) = self.slot(target);
        let body = serde_json::to_vec(tree)?;
        if body.len() + 8 > LIMIT {
            return Ok(());
        }
        let mut tmp = tempfile::NamedTempFile::new_in(&self.dir)?;
        tmp.write_all(&digest((key, body.as_slice())).to_le_bytes())?;
        tmp.write_all(&body)?;
        tmp.persist(path)?;
        Ok(())
    }
}
