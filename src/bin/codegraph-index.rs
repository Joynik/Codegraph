//! Run once at project startup or on demand from the query CLI.
use clap::Parser;
use std::path::PathBuf;

#[derive(Parser)]
#[command(version, about = "Build or refresh a Codegraph source index and exit")]
struct Options {
    #[arg(long, default_value = ".")]
    root: PathBuf,
}
fn main() -> anyhow::Result<()> {
    codegraph::Index::refresh(&Options::parse().root.canonicalize()?)
}
