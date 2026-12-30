//! Register complete graph workers independently of server availability.
use super::*;
use analysis::{Backend, Policy};
use std::hash::{Hash, Hasher};
use std::os::unix::fs::MetadataExt;

#[derive(Default, Clone, Copy)]
pub struct Options {
    pub threads: Option<u64>,
    pub timeout: Option<u64>,
    pub backend: Backend,
}
type Analyze = fn(
    &Path,
    &Path,
    Vec<workspace::Workspace>,
    &[&Path],
    u64,
    Option<u64>,
    bool,
) -> Result<codegraph_api::NativeGraph>;
type Members = fn(&Path) -> Option<std::collections::HashSet<PathBuf>>;
pub fn members(lang: &str) -> Option<Members> {
    driver(lang).and_then(|d| d.members)
}
type Requirements = fn(
    &Path,
    fn(&Path, &str) -> Option<PathBuf>,
    Option<std::time::Duration>,
) -> Vec<(&'static str, Option<bool>, &'static str)>;
pub fn requirements(lang: &str) -> Option<Requirements> {
    driver(lang)?.requirements
}
struct Driver {
    requirements: Option<Requirements>,
    members: Option<Members>,
    lang: &'static str,
    version: &'static str,
    run: Analyze,
}
#[cfg(feature = "dart-native")]
#[path = "native_dart.rs"]
mod dart;

const DRIVERS: &[Driver] = &[
    #[cfg(feature = "dart-native")]
    dart::driver(),
    #[cfg(feature = "python-native")]
    Driver {
        members: None,
        lang: "python",
        requirements: None,
        version: concat!(
            "ty-graph-3-",
            include_str!("../../../tools/python-native/upstream.json")
        ),
        run: |root, bin, _, files, timeout, threads, _| {
            let env: Vec<_> = threads
                .into_iter()
                .map(|n| ("RAYON_NUM_THREADS", n.to_string()))
                .collect();
            codegraph_native_client::graph_files(
                bin,
                root,
                files,
                timeout,
                codegraph_semantic_layer::LIMIT,
                &env,
            )
        },
    },
    #[cfg(feature = "rust-native")]
    Driver {
        members: Some(codegraph_rust_native_adapter::members),
        lang: "rust",
        requirements: Some(codegraph_rust_native_adapter::requirements),
        version: codegraph_rust_native_adapter::VERSION,
        run: |root, bin, roots, _, timeout, threads, fetch| {
            codegraph_rust_native_adapter::graph(root, bin, roots, timeout, threads, fetch)
        },
    },
];
fn driver(lang: &str) -> Option<&'static Driver> {
    DRIVERS.iter().find(|d| d.lang == lang)
}
pub fn known(lang: &str) -> bool {
    driver(lang).is_some()
        || codegraph_languages::provider(lang).is_some_and(|p| p.native)
        || (lang == "rust" && !cfg!(feature = "rust-native"))
        || (lang == "dart" && !cfg!(feature = "dart-native"))
        || (lang == "python" && !cfg!(feature = "python-native"))
}
#[cfg(feature = "dart-native")]
pub(crate) fn hash_dart_tools(hash: &mut impl Hasher) {
    dart::sdk().hash(hash);
    binary("dart").hash(hash);
}
pub fn binary(lang: &str) -> Option<PathBuf> {
    driver(lang)?;
    let name = format!("codegraph-native-{lang}");
    let dir = std::env::current_exe()
        .ok()?
        .canonicalize()
        .ok()?
        .parent()?
        .to_owned();
    let override_path = std::env::var_os(format!("CODEGRAPH_NATIVE_{}", lang.to_ascii_uppercase()))
        .map(PathBuf::from);
    let candidates = if let Some(p) = override_path {
        vec![p]
    } else {
        vec![dir.join(&name), dir.parent()?.join("libexec").join(name)]
    };
    candidates.into_iter().find(|p| {
        p.is_absolute()
            && p.metadata()
                .is_ok_and(|m| m.is_file() && m.mode() & 0o111 != 0)
    })
}
/// Owned by one project watcher. Ordinary commands never share a process.
#[derive(Default)]
pub(crate) struct Watch {
    #[cfg(feature = "dart-native")]
    dart: Option<(u64, dart::Worker)>,
}
impl Watch {
    #[cfg(feature = "dart-native")]
    pub fn expire(&self, now: std::time::Instant) {
        if let Some((_, worker)) = &self.dart {
            worker.expire(now);
        }
    }

    pub fn select(
        &mut self,
        base: &Path,
        args: &Args,
        options: &settings::Options,
    ) -> codegraph::native::Scope {
        let scope = select(base, args, options, Some(self));
        #[cfg(feature = "dart-native")]
        if !codegraph::native::active("dart") {
            self.dart = None;
        }
        scope
    }
}

pub fn scope(base: &Path, args: &Args, options: &settings::Options) -> codegraph::native::Scope {
    select(base, args, options, None)
}

fn select(
    base: &Path,
    args: &Args,
    options: &settings::Options,
    _watch: Option<&mut Watch>,
) -> codegraph::native::Scope {
    #[cfg(feature = "dart-native")]
    let mut watch = _watch;
    let mut plans = Vec::new();
    if args.since.is_none()
        && !args.safe
        && !args.syntax_only
        && !args.no_index
        && args.rust_native.is_none()
    {
        for (lang, mode) in &args.policies {
            let config = options.native.get(lang).copied().unwrap_or_default();
            if *mode != Policy::Native || args.lang.as_deref().is_some_and(|l| l != lang) {
                continue;
            }
            let Some(d) = driver(lang) else { continue };
            let Some(bin) = binary(lang) else { continue };
            let Ok(meta) = bin.metadata() else { continue };
            let mut h = xxhash_rust::xxh3::Xxh3::new();
            (
                d.version,
                &bin,
                meta.dev(),
                meta.ino(),
                meta.ctime(),
                meta.ctime_nsec(),
                config.threads,
                workspace::dependency_stamp(base, lang),
            )
                .hash(&mut h);
            #[cfg(feature = "dart-native")]
            if lang == "dart" {
                let sdk = dart::sdk();
                sdk.hash(&mut h);
                if let Some(path) = sdk {
                    for file in ["version", "lib/libraries.json", "lib/core/core.dart"] {
                        if let Ok(meta) = path.join(file).metadata() {
                            (meta.dev(), meta.ino(), meta.ctime(), meta.ctime_nsec()).hash(&mut h);
                        }
                    }
                }
            }
            workspace::hash_environment(&mut h);
            #[cfg(feature = "dart-native")]
            let worker = if lang == "dart"
                && let Some(watch) = watch.as_deref_mut()
            {
                let identity = h.finish();
                let idle = std::time::Duration::from_secs(
                    options.idle_timeout.get(lang).copied().unwrap_or_else(|| {
                        codegraph_languages::provider(lang).map_or(300, |p| p.idle_seconds)
                    }),
                );
                if watch
                    .dart
                    .as_ref()
                    .is_some_and(|(key, worker)| *key != identity || worker.idle != idle)
                {
                    watch.dart = None;
                }
                Some(
                    watch
                        .dart
                        .get_or_insert_with(|| (identity, dart::Worker::new(idle, identity)))
                        .1
                        .clone(),
                )
            } else {
                None
            };
            let dynamic = options.configured.get(lang) != Some(&Policy::Native);
            let mut request = args.clone();
            request.lang = Some(lang.clone());
            request.root = Some(base.to_owned());
            plans.push(codegraph::native::Provider {
                language: lang.clone(),
                identity: h.finish(),
                markers: codegraph_languages::provider(lang).map_or(&[], |p| p.markers),
                dependency_stamp: workspace::dependency_stamp,
                dynamic,
                analyze: Box::new(move |root, files| {
                    let seconds = config.timeout.unwrap_or(request.index_timeout);
                    let signals = interrupts()?;
                    let stop = signals.stop.clone();
                    let _budget =
                        process::scope(Some(std::time::Duration::from_secs(seconds)), move || {
                            stop.load(Ordering::Relaxed) || watch_cancelled()
                        });
                    let result = (|| {
                        // File-based providers already have the validated snapshot paths.
                        let roots = if d.members.is_some() {
                            workspace::for_provider(root, &request)?
                        } else {
                            Vec::new()
                        };
                        process::check()?;
                        #[cfg(feature = "dart-native")]
                        if let Some(worker) = &worker {
                            match worker.graph(root, &bin, files) {
                                Ok(graph) => return Ok(graph),
                                Err(error) => {
                                    // Older binaries only understand --graph. Also
                                    // recover from a lost worker within the same budget.
                                    process::check()?;
                                    crate::logging::error("native_session", &error);
                                }
                            }
                        }
                        (d.run)(
                            root,
                            &bin,
                            roots,
                            files,
                            config.timeout.unwrap_or(request.index_timeout),
                            config.threads,
                            request.fetch_deps,
                        )
                    })();
                    if process::cancelled() {
                        return Err(anyhow::anyhow!(codegraph::native::Interrupted));
                    }
                    result
                }),
            });
        }
    }
    #[cfg(feature = "dart-native")]
    let cache = watch.and_then(|w| w.dart.as_ref().map(|(_, worker)| worker.validated.clone()));
    #[cfg(not(feature = "dart-native"))]
    let cache = None;
    codegraph::native::select_cached(
        base,
        plans,
        |e| crate::logging::error("native_index", e),
        cache,
    )
}
pub fn requested(options: &settings::Options, lang: &str) -> bool {
    options.configured.get(lang) == Some(&Policy::Native)
        || (options.configured.get(lang) == Some(&Policy::Dynamic)
            && options
                .native
                .get(lang)
                .is_some_and(|v| v.backend == Backend::Native))
}

use codegraph_native_client::process;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
thread_local! {
 static WATCH:std::cell::OnceCell<Box<dyn Fn()->bool>>=const{std::cell::OnceCell::new()};
}
pub(crate) fn watch_stop(check: impl Fn() -> bool + 'static) {
    WATCH.with(|w| {
        let _ = w.set(Box::new(check));
    });
}
fn watch_cancelled() -> bool {
    WATCH.with(|w| w.get().is_some_and(|f| f()))
}

// Unregistering the last signal-hook action does not restore SIG_DFL.
// Outside foreground provider work, defer to the normal terminal action.
static DEFAULT_ACTION: AtomicBool = AtomicBool::new(true);
static INSTALL: std::sync::LazyLock<std::io::Result<()>> = std::sync::LazyLock::new(|| {
    for sig in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
        signal_hook::flag::register_conditional_default(sig, &DEFAULT_ACTION)?;
    }
    Ok(())
});
pub(crate) fn session_handles_signals() {
    DEFAULT_ACTION.store(false, Ordering::SeqCst);
}
struct Interrupts {
    stop: Arc<AtomicBool>,
    handlers: Vec<signal_hook::SigId>,
}
impl Drop for Interrupts {
    fn drop(&mut self) {
        if !self.handlers.is_empty() {
            DEFAULT_ACTION.store(true, Ordering::SeqCst);
        }
        for id in self.handlers.drain(..) {
            signal_hook::low_level::unregister(id);
        }
    }
}
fn interrupts() -> Result<Interrupts> {
    let mut guard = Interrupts {
        stop: Arc::default(),
        handlers: vec![],
    };
    if !WATCH.with(|w| w.get().is_some()) {
        INSTALL
            .as_ref()
            .map_err(|e| anyhow::anyhow!(e.to_string()))?;
        for sig in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
            guard
                .handlers
                .push(signal_hook::flag::register(sig, guard.stop.clone())?);
        }
        DEFAULT_ACTION.store(false, Ordering::SeqCst);
    }
    Ok(guard)
}
