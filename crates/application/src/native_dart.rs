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
        version: "dart-graph-2",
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

struct Live {
    stamp: u64,
    session: Session,
    revisions: revisions::Revisions,
    used: Instant,
}

#[derive(Clone)]
pub(super) struct Worker {
    live: Arc<Mutex<Option<Live>>>,
    pub idle: Duration,
    pub validated: codegraph::native::DartCache,
}

impl Worker {
    pub fn new(idle: Duration) -> Self {
        Self {
            live: Arc::default(),
            validated: Default::default(),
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
