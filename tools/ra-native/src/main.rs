use anyhow::{Context, Result, ensure};

use codegraph_api::{NATIVE_PROTOCOL, NativeDelta, NativeInput};
use std::{
    env,
    io::{self, Write},
    path::PathBuf,
};

#[cfg(feature = "standalone")]
use {
    codegraph::Index,
    codegraph_api::{Point, Source},
    std::{collections::HashMap, path::Path, time::Instant},
};
#[cfg(feature = "standalone")]
type Baseline = HashMap<Point, Point>;
#[cfg(feature = "standalone")]
fn collect(root: &Path) -> Result<(Vec<Source>, Baseline)> {
    let mut fallback = HashMap::new();
    Index::refresh_with_output(root, false)?;
    let index = Index::current(root)?;
    let graph = index.graph()?;
    let mut sources = Vec::new();
    for m in &graph.files {
        let mut source = Source {
            path: m.path.clone(),
            ..Default::default()
        };
        if codegraph::language(&m.path) == Some("rust") {
            for f in &m.functions {
                source.defs.push((f.line, f.col));
                for c in f.calls.iter().filter(|c| !c.callback) {
                    let to = c.to.and_then(|id| {
                        let t = graph.function(id);
                        (codegraph::language(&graph.files[id.0].path) == Some("rust"))
                            .then_some((id.0, t.line, t.col))
                    });
                    source.calls.insert((c.line, c.col));
                    if let Some(target) = to {
                        fallback.insert((sources.len(), c.line, c.col), target);
                    }
                }
            }
        }
        sources.push(source);
    }
    Ok((sources, fallback))
}

fn main() -> Result<()> {
    #[cfg(feature = "standalone")]
    let start = Instant::now();
    let mut args = env::args_os().skip(1).peekable();
    let prepared = args.next_if(|a| a == "--prepared").is_some();
    let root = PathBuf::from(
        args.next()
            .context("usage: codegraph-ra ROOT [NESTED_WORKSPACE ...]")?,
    )
    .canonicalize()?;
    let mut roots = vec![root.clone()];
    for arg in args {
        let path = root.join(arg).canonicalize()?;
        ensure!(path.starts_with(&root), "workspace outside project");
        roots.push(path);
    }
    roots.sort_by_key(|p| std::cmp::Reverse(p.components().count()));
    roots.dedup();

    if prepared {
        if roots.len() > 1 && !root.join("Cargo.toml").is_file() {
            roots.retain(|r| r != &root);
        }
        let request: NativeInput = serde_json::from_reader(io::stdin().lock())?;
        ensure!(
            request.version == NATIVE_PROTOCOL,
            "incompatible native protocol"
        );
        let calls = codegraph_rust_native::resolve(&root, &roots, &request.sources)?;
        let delta = NativeDelta {
            version: NATIVE_PROTOCOL,
            calls: calls.into_iter().collect(),
        };
        let mut out = io::BufWriter::new(io::stdout().lock());
        serde_json::to_writer(&mut out, &delta)?;
        out.flush()?;
        return Ok(());
    }
    #[cfg(not(feature = "standalone"))]
    anyhow::bail!("this worker requires --prepared");
    #[cfg(feature = "standalone")]
    {
        let (sources, fallback) = collect(&root)?;
        let resolved = codegraph_rust_native::resolve(&root, &roots, &sources)?;
        let mut out = io::BufWriter::new(io::stdout().lock());
        let point = |(i, l, c): Point| (&sources[i].path, l, c);
        for (i, source) in sources.iter().enumerate() {
            for &(l, c) in &source.calls {
                let syntax = fallback.get(&(i, l, c)).copied();
                let site = (i, l, c);
                let native = resolved.get(&site).copied();
                if let Some(dest) = native.or(syntax) {
                    serde_json::to_writer(&mut out, &(point(site), point(dest), native.is_some()))?;
                    writeln!(out)?;
                }
            }
        }
        out.flush()?;
        eprintln!("total={:?}", start.elapsed());
        Ok(())
    }
}
