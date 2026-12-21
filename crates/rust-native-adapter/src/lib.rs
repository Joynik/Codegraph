//! Prepare Rust workspace evidence and reject unknown or duplicate worker sites.
use anyhow::{Context, Result, ensure};
use codegraph_api::{NATIVE_PROTOCOL, NativeInput, Source};
use codegraph_core::graph::Graph;
use codegraph_project::language;
use codegraph_semantic_layer::{LIMIT, Layer, Point};
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
};
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
pub fn prepare(
    base: &Path,
    workspaces: Vec<(PathBuf, String)>,
    graph: &Graph,
) -> Result<Option<(Vec<PathBuf>, NativeInput)>> {
    let mut roots = vec![base.to_owned()];
    for (root, lang) in workspaces {
        if lang == "rust"
            && root != base
            && root.starts_with(base)
            && root.join("Cargo.toml").is_file()
        {
            roots.push(root)
        }
    }
    let mut sources = Vec::new();
    for m in &graph.files {
        if language(&m.path) != Some("rust") {
            continue;
        }
        let mut source = Source {
            path: m.path.clone(),
            ..Default::default()
        };
        for f in &m.functions {
            source.defs.push((f.line, f.col));
            source.calls.extend(
                f.calls
                    .iter()
                    .filter(|c| !c.callback)
                    .map(|c| (c.line, c.col)),
            );
        }
        source.defs.sort_unstable();
        sources.push(source);
    }
    if sources.is_empty() {
        return Ok(None);
    }
    Ok(Some((
        roots,
        NativeInput {
            version: NATIVE_PROTOCOL,
            sources,
        },
    )))
}
pub fn analyze(
    bin: &Path,
    base: &Path,
    roots: &[PathBuf],
    request: NativeInput,
    timeout: u64,
    key: u64,
    settings: u64,
) -> Result<Layer> {
    let delta = codegraph_native_client::execute(bin, base, roots, &request, timeout, LIMIT)?;
    ensure!(
        delta.version == NATIVE_PROTOCOL,
        "incompatible Native protocol"
    );
    let mut layer = Layer {
        key,
        settings,
        partial: Some(vec![]),
        offline: Some(settings),
        ..Default::default()
    };
    let mut seen = HashSet::new();
    for (site, (j, y, x)) in delta.calls {
        let (i, l, c) = site;
        let from = request.sources.get(i).context("invalid Native source")?;
        let to = request
            .sources
            .get(j)
            .context("invalid Native destination")?;
        ensure!(
            seen.insert(site)
                && from.calls.contains(&(l, c))
                && to.defs.binary_search(&(y, x)).is_ok(),
            "invalid Native evidence"
        );
        layer
            .calls
            .push((Point(from.path.clone(), l, c), Point(to.path.clone(), y, x)));
    }
    layer
        .calls
        .sort_unstable_by(|a, b| (&a.0.0, a.0.1, a.0.2).cmp(&(&b.0.0, b.0.1, b.0.2)));
    Ok(layer)
}
use std::hash::{Hash, Hasher};
use std::os::unix::fs::MetadataExt;
pub fn profile(
    base: &Path,
    bin: &Path,
    graph: &Graph,
    stamp: impl Fn(&Path, &str) -> u64,
    environment: impl FnOnce(&mut xxhash_rust::xxh3::Xxh3),
) -> Result<u64> {
    let m = bin.metadata()?;
    ensure!(m.is_file(), "invalid Native worker");
    let mut h = xxhash_rust::xxh3::Xxh3::new();
    (
        VERSION,
        codegraph_native_client::VERSION,
        codegraph_semantic_layer::VERSION,
        NATIVE_PROTOCOL,
        base,
        bin,
        m.dev(),
        m.ino(),
        m.ctime(),
        m.ctime_nsec(),
        stamp(base, "rust"),
    )
        .hash(&mut h);
    for path in graph.configs.keys().filter(|p| p.ends_with("Cargo.toml")) {
        if let Some(parent) = path.parent() {
            stamp(&base.join(parent), "rust").hash(&mut h);
        }
    }
    environment(&mut h);
    Ok(h.finish())
}

/// Native entry point for the standalone graph protocol. Select only Cargo roots.
pub fn graph(
    base: &Path,
    bin: &Path,
    workspaces: Vec<(PathBuf, String)>,
    timeout: u64,
    threads: Option<u64>,
    fetch: bool,
) -> Result<codegraph_api::NativeGraph> {
    let mut roots = vec![base.to_owned()];
    for (path, lang) in workspaces {
        if lang == "rust"
            && path != base
            && path.starts_with(base)
            && path.join("Cargo.toml").is_file()
        {
            roots.push(path);
        }
    }
    ensure!(
        roots.len() > 1 || base.join("Cargo.toml").is_file(),
        "no Cargo workspace"
    );
    let deadline = std::time::Instant::now();
    for root in roots.iter().filter(|p| p.join("Cargo.toml").is_file()) {
        let label = root.strip_prefix(base).unwrap_or(root);
        let label = if label.as_os_str().is_empty() {
            Path::new(".")
        } else {
            label
        };
        let budget = || std::time::Duration::from_secs(timeout).saturating_sub(deadline.elapsed());
        match dependencies::check(root, false, budget()) {
            Ok(None) => continue,
            Ok(Some(reason)) => {
                eprintln!("Native Rust {label:?}: cargo metadata --offline: {reason}")
            }
            Err(e) => {
                eprintln!("Native Rust {label:?}: dependency check failed: {e}");
                continue;
            }
        }
        if fetch {
            match dependencies::check(root, true, budget()) {
                Ok(None) => eprintln!("Native Rust {label:?}: dependencies ready"),
                Ok(Some(reason)) => {
                    eprintln!("Native Rust {label:?}: cargo fetch failed: {reason}")
                }
                Err(e) => eprintln!("Native Rust {label:?}: cargo fetch failed: {e}"),
            }
        } else {
            eprintln!("For trusted projects retry with codegraph index --fetch-deps");
        }
    }
    let timeout = timeout.saturating_sub(deadline.elapsed().as_secs());
    ensure!(timeout > 0, "Native dependency preparation timed out");
    let mut env = vec![
        ("CODEGRAPH_NATIVE_SLICES", "1".to_owned()),
        ("CARGO_NET_OFFLINE", "true".to_owned()),
        (
            "_RJEM_MALLOC_CONF",
            "narenas:1,dirty_decay_ms:0,muzzy_decay_ms:0".to_owned(),
        ),
    ];
    if let Some(n) = threads {
        env.push(("CODEGRAPH_NATIVE_THREADS", n.to_string()));
    }
    codegraph_native_client::graph(bin, base, &roots, timeout, LIMIT, &env)
}
mod dependencies;
pub use codegraph_rust_project::membership::members;

/// None means a live probe is needed. Discovery never invokes a toolchain proxy.
pub fn requirements(
    root: &Path,
    executable: fn(&Path, &str) -> Option<PathBuf>,
    budget: Option<std::time::Duration>,
) -> Vec<(&'static str, Option<bool>, &'static str)> {
    let compiler = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".into());
    let rustc = executable(root, &compiler).is_some();
    let cargo = executable(root, "cargo").is_some();
    let manifest = root.join("Cargo.toml").is_file();
    let mut checks = vec![
        ("cargo", Some(cargo), "Install Cargo and add it to PATH."),
        (
            "rustc",
            Some(rustc),
            "Install rustc or correct RUSTC and PATH.",
        ),
        (
            "Cargo.toml",
            Some(manifest),
            "Open a Cargo project or select syntax.",
        ),
    ];
    let mut src = std::env::var_os("RUST_SRC_PATH")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute() && p.join("core/src/lib.rs").is_file())
        .map(|_| true);
    let mut deps = None;
    if let Some(timeout) = budget {
        let start = std::time::Instant::now();
        if rustc {
            let sysroot = codegraph_native_client::dependency_command(timeout, true, |_| {
                let mut cmd = std::process::Command::new(&compiler);
                cmd.current_dir(root)
                    .env("RUSTUP_AUTO_INSTALL", "0")
                    .args(["--print", "sysroot"]);
                Ok(cmd)
            })
            .ok()
            .filter(|o| o.status.success())
            .and_then(|o| String::from_utf8(o.stdout).ok())
            .map(|s| PathBuf::from(s.trim()))
            .filter(|p| p.is_absolute());
            if let Some(path) = sysroot {
                src.get_or_insert_with(|| {
                    path.join("lib/rustlib/src/rust/library/core/src/lib.rs")
                        .is_file()
                });
            } else {
                checks.push((
                    "toolchain",
                    Some(false),
                    "Select an installed Rust toolchain for this workspace.",
                ));
            }
        }
        if cargo && manifest {
            deps = Some(matches!(
                dependencies::check(root, false, timeout.saturating_sub(start.elapsed())),
                Ok(None)
            ));
        }
    }
    checks.push((
        "rust-src",
        src,
        "Run rustup component add rust-src or set RUST_SRC_PATH to the Rust library sources.",
    ));
    checks.push((
        "dependencies",
        deps,
        "Check Cargo.toml and Cargo.lock. For a trusted project run codegraph index --fetch-deps.",
    ));
    checks
}
