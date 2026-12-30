//! Graph publication, lookup, fixed-point inference and reverse traversal.
pub mod graph;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
pub use codegraph_api::{GRAPH_PROTOCOL, NativeGraph, NativeWorkspace, Receiver};
