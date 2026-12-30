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
    Native,
    #[serde(alias = "index")]
    Indexed,
    #[serde(alias = "auto", alias = "adaptive")]
    Dynamic,
}
/// Language-owned decisions used by static and live queries.
#[derive(Clone, Copy, Default)]
pub struct QueryRules {
    pub hybrid: bool,
    pub immediate_callbacks: bool,
    pub dispatch: Option<&'static str>,
    pub ambiguity: Option<&'static str>,
    pub effect_detail: bool,
    pub resolve_imports: bool,
    pub unique_sites: bool,
}
/// Static declaration used for discovery, parsing and workspace invalidation.
pub struct Provider<G> {
    pub name: &'static str,
    pub version: &'static str,
    pub extensions: &'static [&'static str],
    pub query: fn() -> QueryRules,
    pub idle_seconds: u64,
    pub native: bool,
    pub adapter: Option<&'static str>,
    pub legacy_receiver: fn(&Receiver) -> bool,
    pub test_path: fn(&str) -> bool,
    pub app_dirs: &'static [&'static str],
    pub compiler: Option<&'static str>,
    pub interpreters: &'static [&'static str],
    pub build_manifest: Option<&'static str>,
    pub configuration: fn(&str) -> bool,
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
/// Stable provider-defined name. Built-in names retain their original wire spelling.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Debug)]
#[serde(transparent)]
pub struct Frontend(pub std::borrow::Cow<'static, str>);
impl Frontend {
    pub const fn named(name: &'static str) -> Self {
        Self(std::borrow::Cow::Borrowed(name))
    }
    pub fn name(&self) -> &str {
        &self.0
    }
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
#[derive(Clone, Debug, serde::Deserialize, serde::Serialize, PartialEq, Eq)]
#[serde(transparent)]
pub struct Adapter(pub std::borrow::Cow<'static, str>);
impl Adapter {
    pub const fn named(name: &'static str) -> Self {
        Self(std::borrow::Cow::Borrowed(name))
    }
}
/// Snapshot-local file and definition offsets. Never retain across publications.
pub type Id = (usize, usize);

/// Read-only access for passes that should not own a snapshot.
pub trait GraphRead {
    type Definition;
    fn definition(&self, id: Id) -> &Self::Definition;
    fn definitions(&self) -> impl Iterator<Item = (Id, &Self::Definition)>;
}

/// One pending write per site, in the same order as the snapshot.
pub struct SiteResolution {
    pub target: Option<Id>,
    pub immediate: bool,
}
pub trait Publish {
    fn publish(&mut self, result: SiteResolution);
}

/// A complete provider graph. Unlike the legacy overlay, positions need no host parser.
/// Each workspace uses file indices local to its own files array.
pub const GRAPH_PROTOCOL: u32 = 3;
#[derive(Serialize, Deserialize)]
pub struct NativeGraph {
    pub version: u32,
    pub language: String,
    pub workspaces: Vec<NativeWorkspace>,
}
#[derive(Clone, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct NativeWorkspace {
    pub files: Vec<std::path::PathBuf>,
    pub definitions: Vec<NativeDefinition>,
    pub sites: Vec<(Point, Point, Option<Point>)>,
    /// Resolved only under an alternate configuration, never an active override.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub conditional: Vec<Point>,
    /// Function arguments are candidate callbacks, separate from direct calls.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub callbacks: Vec<Point>,
    /// Subset of callbacks invoked inside a deferred initializer closure.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub deferred: Vec<Point>,
    pub partial: bool,
    /// Local file indices with incomplete evidence when the rest of the workspace is usable.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub partial_files: Vec<usize>,
    /// Site in this workspace -> project-relative definition in another workspace.
    /// Like local points, line and Unicode column are one-based.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub external: Vec<(Point, std::path::PathBuf, usize, usize)>,
}
#[derive(Clone, Eq, PartialEq, Serialize, Deserialize)]
pub struct NativeDefinition {
    pub at: Point,
    pub name: String,
    pub owner: String,
    pub end: usize,
    pub test: bool,
}
