//! Contracts shared by the application, graph and language providers.
use serde::{Deserialize, Serialize};
use std::path::Path;
#[derive(Default, Clone, Copy, Deserialize, Serialize, PartialEq, Eq, Debug)]
#[serde(rename_all = "lowercase")]
pub enum Policy {
    #[default]
    #[serde(rename = "legacy")]
    Legacy,
    #[serde(alias = "off")]
    Syntax,
    #[serde(alias = "index")]
    Indexed,
    #[serde(alias = "auto", alias = "adaptive")]
    Dynamic,
}
/// Static declaration used for discovery, parsing and workspace invalidation.
pub struct Provider<G> {
    pub name: &'static str,
    pub version: &'static str,
    pub extensions: &'static [&'static str],
    pub markers: &'static [&'static str],
    pub dependencies: &'static [&'static str],
    pub grammar: fn(&Path) -> G,
}
/// A position is one-based and counts Unicode scalar values.
pub type Point = (usize, usize, usize);
#[derive(Default, Serialize, Deserialize)]
pub struct Source {
    pub path: std::path::PathBuf,
    pub defs: Vec<(usize, usize)>,
    pub calls: std::collections::BTreeSet<(usize, usize)>,
}
pub fn single<T>(mut iter: impl Iterator<Item = T>) -> Option<T> {
    let first = iter.next()?;
    iter.next().is_none().then_some(first)
}
pub mod conditions;
pub mod inference;
#[derive(Serialize, Deserialize, Clone, PartialEq)]
pub enum Frontend {
    Rust,
    Python,
    TypeScript,
    Swift,
    Dart,
}
#[derive(Serialize, Deserialize, Clone, PartialEq)]
pub enum Receiver {
    Fixture(usize, usize),
    Imported(String, String),
    Local,
    This,
    Super,
    Namespace(String),
    Named(String),
    Typed(String),
    TraitMethod(String, String),
    Inferred(inference::Key, Frontend),
    Forwarded,
    Unknown,
}

pub const NATIVE_PROTOCOL: u32 = 1;
#[derive(Serialize, Deserialize)]
pub struct NativeInput {
    pub version: u32,
    pub sources: Vec<Source>,
}
#[derive(Serialize, Deserialize)]
pub struct NativeDelta {
    pub version: u32,
    pub calls: Vec<(Point, Point)>,
}
#[derive(Clone, Serialize, Deserialize)]
pub struct Relation {
    pub kind: String,
    pub symbol: String,
    pub detail: String,
    pub line: usize,
    pub column: usize,
}
#[derive(Clone, Copy, Debug, serde::Deserialize, serde::Serialize, PartialEq, Eq)]
pub enum Adapter {
    #[serde(rename = "rust-analyzer")]
    RustAnalyzer,
    #[serde(skip)]
    Generic,
}
