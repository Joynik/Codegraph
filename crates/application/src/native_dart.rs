//! Locate the same Dart SDK for analysis, snapshot identity and doctor.
#[path = "native_dart/revisions.rs"]
mod revisions;
use anyhow::{Context, Result};
use codegraph_native_client::session::Session;
use codegraph_semantic_layer::LIMIT;
use std::{
    collections::BTreeSet,
    hash::{Hash, Hasher},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

fn sdk_at(path: &Path) -> Option<PathBuf> {
    let sdk = path.canonicalize().ok()?;
    sdk.join("lib/core/core.dart").is_file().then_some(sdk)
}

pub(super) fn sdk() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("DART_SDK") {
        let path = PathBuf::from(path);
        return path.is_absolute().then(|| sdk_at(&path))?;
    }
    if let Some(root) = std::env::var_os("FLUTTER_ROOT") {
        let root = PathBuf::from(root);
        if root.is_absolute() {
            return sdk_at(&root.join("bin/cache/dart-sdk"));
        }
    }
    // Resolve both a standalone SDK and Flutter's bin/dart wrapper without
    // executing a project-provided command during queries.
    for dir in std::env::split_paths(&std::env::var_os("PATH")?).filter(|p| p.is_absolute()) {
        if let Ok(binary) = dir.join("dart").canonicalize()
            && let Some(bin) = binary.parent()
            && let Some(root) = bin.parent()
            && let Some(sdk) = sdk_at(root).or_else(|| sdk_at(&bin.join("cache/dart-sdk")))
        {
            return Some(sdk);
        }
    }
    None
}

pub(super) const fn driver() -> super::Driver {
    super::Driver {
        members: None,
        lang: "dart",
        requirements: Some(|_, _, _| {
            vec![(
                "sdk",
                Some(sdk().is_some()),
                "Set DART_SDK to the SDK root or FLUTTER_ROOT to the Flutter installation.",
            )]
        }),
        version: "dart-graph-3",
        run: |root, bin, _, files, timeout, _, _| {
            codegraph_native_client::graph_files(bin, root, files, timeout, LIMIT, &environment()?)
        },
    }
}

fn environment() -> Result<[(&'static str, String); 1]> {
    let path = sdk().context("Dart SDK unavailable")?;
    Ok([(
        "DART_SDK",
        path.to_str().context("Invalid Dart SDK path")?.to_owned(),
    )])
}

// Give the standalone worker shorter idle collection opportunities and
// less growth headroom. The VM remains free to grow for larger workspaces.
const WATCH_VM_OPTIONS: &str = concat!(
    "--old_gen_growth_space_ratio=10,--old_gen_growth_rate=128,",
    "--new_gen_semi_max_size=16,--idle_timeout_micros=500000,",
    "--idle_duration_micros=25000"
);

fn summary_directory(root: &Path) -> Option<String> {
    let cache = codegraph::Index::existing_cache_dir(root).ok()??;
    let path = cache.join("dart-summaries");
    crate::settings::private_dir(&path).ok()?;
    path.to_str().map(str::to_owned)
}

fn memory_options(root: &Path, stamp: u64, custom_vm: bool) -> Vec<(&'static str, String)> {
    // Never inherit a cache path from outside the active project. An empty
    // value tells the worker to keep using just its bounded memory store.
    let mut options = vec![
        (
            "CODEGRAPH_DART_CACHE",
            summary_directory(root).unwrap_or_default(),
        ),
        ("CODEGRAPH_DART_CACHE_ID", format!("{stamp:016x}")),
    ];
    if !custom_vm {
        options.push(("DART_VM_OPTIONS", WATCH_VM_OPTIONS.to_owned()));
    }
    options
}

struct Live {
    stamp: u64,
    session: Session,
    revisions: revisions::Revisions,
    used: Instant,
}

#[derive(Clone)]
pub(super) struct Worker {
    live: Arc<Mutex<Option<Live>>>,
    identity: u64,
    pub idle: Duration,
    pub validated: codegraph::native::DartCache,
}

impl Worker {
    pub fn new(idle: Duration, identity: u64) -> Self {
        Self {
            live: Arc::default(),
            validated: Default::default(),
            identity,
            idle,
        }
    }

    pub fn expire(&self, now: Instant) {
        if let Ok(mut slot) = self.live.try_lock()
            && slot
                .as_ref()
                .is_none_or(|s| now.saturating_duration_since(s.used) >= self.idle)
        {
            *slot = None;
            self.validated.clear();
        }
    }

    pub fn graph(
        &self,
        root: &Path,
        bin: &Path,
        files: &[&Path],
    ) -> Result<codegraph_api::NativeGraph> {
        // Root configuration, SDK and binary are in the provider identity.
        // Nested packages can change their resolution independently.
        let mut hash = xxhash_rust::xxh3::Xxh3::new();
        self.identity.hash(&mut hash);
        let mut dirs = BTreeSet::new();
        for file in files {
            for dir in file.ancestors().skip(1) {
                if dir.as_os_str().is_empty() || !dirs.insert(dir) {
                    break;
                }
                dir.hash(&mut hash);
                crate::workspace::dependency_stamp(&root.join(dir), "dart").hash(&mut hash);
            }
        }
        let stamp = hash.finish();
        let mut slot = self
            .live
            .lock()
            .map_err(|_| anyhow::anyhow!("Dart worker unavailable"))?;
        let (worker, mut revisions) = match slot.take().filter(|s| s.stamp == stamp) {
            Some(s) => (s.session, s.revisions),
            None => {
                self.validated.clear();
                let mut env = environment()?.to_vec();
                env.extend(memory_options(
                    root,
                    stamp,
                    std::env::var_os("DART_VM_OPTIONS").is_some(),
                ));
                env.push(("CODEGRAPH_DART_DELTAS", "1".into()));
                let context_ms = (self.idle.as_millis() / 2).clamp(1, 60_000);
                env.push(("CODEGRAPH_DART_CONTEXT_IDLE_MS", context_ms.to_string()));
                (
                    Session::start(bin, root, &env)?,
                    revisions::Revisions::default(),
                )
            }
        };
        let selection = if revisions.reusable(files) {
            &[][..]
        } else {
            files
        };
        let (session, graph) = worker.exchange(selection, LIMIT, |frame| {
            revisions.apply(files, frame, LIMIT)
        })?;
        *slot = Some(Live {
            stamp,
            session,
            revisions,
            used: Instant::now(),
        });
        Ok(graph)
    }
}

#[test]
fn only_use_private_summary_storage_and_preserve_explicit_vm_options() {
    use std::os::unix::fs::symlink;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let state = root.join(".codegraph");
    crate::settings::private_dir(&state).unwrap();
    let cache = codegraph::Index::cache_dir(&root).unwrap();
    let folder = cache.join("dart-summaries");
    let vars = |custom| {
        memory_options(&root, 255, custom)
            .into_iter()
            .collect::<std::collections::BTreeMap<_, _>>()
    };
    let options = vars(false);
    assert_eq!(Path::new(&options["CODEGRAPH_DART_CACHE"]), folder);
    assert_eq!(options["CODEGRAPH_DART_CACHE_ID"], "00000000000000ff");
    assert!(options["DART_VM_OPTIONS"].contains("--idle_timeout_micros="));
    assert!(!vars(true).contains_key("DART_VM_OPTIONS"));
    std::fs::remove_dir(&folder).unwrap();
    symlink(&state, &folder).unwrap();
    assert!(vars(false)["CODEGRAPH_DART_CACHE"].is_empty());
}
