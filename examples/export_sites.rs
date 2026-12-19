//! Export resolved calls from the current indexed project for benchmarks/compare_sites.py.
use std::io::{self, Write};

fn main() -> anyhow::Result<()> {
    let index = codegraph::Index::require(&std::env::current_dir()?)?;
    let graph = index.graph()?;
    let mut out = io::BufWriter::new(io::stdout().lock());
    for (id, caller) in graph.definitions() {
        for call in &caller.calls {
            let Some(to) = call.to else { continue };
            let target = graph.function(to);
            serde_json::to_writer(
                &mut out,
                &(
                    &graph.files[id.0].path,
                    caller.line,
                    caller.col,
                    call.line,
                    call.col,
                    &graph.files[to.0].path,
                    target.line,
                    target.col,
                    call.callback,
                ),
            )?;
            writeln!(out)?;
        }
    }
    out.flush()?;
    Ok(())
}
