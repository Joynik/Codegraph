//! Stored facts only. No parser, resolver or language registry.
use codegraph_api::{Frontend, Id, Publish, Receiver, Relation, SiteResolution, inference};
pub use codegraph_facts::build;
pub use codegraph_facts::cargo;
pub use codegraph_facts::dart;
pub use codegraph_facts::dom;
pub use codegraph_facts::ffi;
pub use codegraph_facts::swift;
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::{collections::BTreeMap, path::PathBuf};
pub use swift::Build;
pub mod config;
mod relations;
#[derive(Serialize, Deserialize, Clone)]
pub struct Namespace {
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub imports: BTreeMap<String, (String, String)>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub globs: Vec<String>,
    pub name: String,
    pub start: (usize, usize),
    pub end: (usize, usize),
}
impl Namespace {
    pub fn contains(&self, at: (usize, usize)) -> bool {
        self.start <= at && at < self.end
    }
}
impl Publish for Call {
    fn publish(&mut self, result: SiteResolution) {
        self.to = result.target;
        self.immediate = result.immediate;
    }
}
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum AnalysisIssue {
    Syntax(usize, usize),
    Embedded,
    FragmentLimit,
}
impl Module {
    pub fn flag(&mut self, issue: AnalysisIssue) {
        self.incomplete = true;
        if !self.issues.contains(&issue) {
            self.issues.push(issue);
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Default)]
pub struct Module {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub endpoints: Vec<crate::ffi::Endpoint>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub builds: Vec<crate::build::Fact>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dom: Option<Box<crate::dom::Data>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dart_imports: Vec<crate::dart::Import>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub swift: Option<Box<crate::swift::Data>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub facts: Option<Box<inference::Facts>>,
    pub path: PathBuf,
    pub functions: Vec<Function>,
    #[serde(with = "relations::storage")]
    pub relations: Vec<Relation>,
    pub globs: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub inline: Vec<Namespace>,
    pub children: Vec<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub child_paths: BTreeMap<String, PathBuf>,
    pub imports: BTreeMap<String, (String, String)>,
    pub exports: BTreeMap<String, (String, String)>,
    pub bases: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub python_bases: BTreeMap<String, Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub swift_hashes: Option<(u128, Option<u128>)>,
    pub incomplete: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub issues: Vec<AnalysisIssue>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub links_incomplete: bool,
    pub indirect: Vec<String>,
}
#[derive(Serialize, Deserialize, Clone)]
pub struct Function {
    pub name: String,
    pub owner: String,
    pub line: usize,
    pub col: usize,
    pub end: usize,
    pub test: bool,
    pub parent: Option<usize>,
    #[serde(default)]
    pub invokes_first: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub flow: Vec<Landmark>,
    pub calls: Vec<Call>,
}

#[derive(Serialize, Deserialize, Clone)]
pub struct Landmark {
    pub role: Box<str>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub condition: Option<Box<str>>,
    pub line: usize,
    pub end: usize,
}
#[derive(Serialize, Deserialize, Clone, Copy)]
#[serde(rename_all = "lowercase")]
#[derive(Debug)]
pub enum Effect {
    Read,
    Write,
    Delete,
    Process,
    Network,
    Event,
    State,
    Database,
}
impl Function {
    pub fn immediate_via(&self, c: &Call) -> Option<&str> {
        if !c.immediate {
            return None;
        }
        Some(&self.calls.get(c.via? as usize)?.name)
    }
    pub fn label(&self) -> String {
        if self.owner.is_empty() {
            self.name.clone()
        } else {
            format!("{}.{}", self.owner, self.name)
        }
    }
}
#[derive(Serialize, Deserialize, Clone)]
pub struct Call {
    // The disk graph stays immutable. Keep the original destination when a
    // query overlays a different semantic target.
    #[serde(skip)]
    pub confirmed: bool,
    #[serde(skip)]
    pub displaced: Option<Box<Id>>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub context_manager: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_mode: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub operation: Option<Box<str>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effect: Option<Effect>,
    pub name: String,
    pub line: usize,
    pub col: usize,
    pub render: bool,
    pub callback: bool,
    #[serde(default)]
    pub lambda_body: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub via: Option<u32>,
    #[serde(default)]
    pub immediate: bool,
    pub receiver: Receiver,
    pub to: Option<Id>,
}
impl Call {
    pub fn forwarded_call(&self) -> bool {
        self.receiver == Receiver::Forwarded
    }
}
pub use cargo::rust_file_module;
pub fn file_module(path: &Path) -> Option<&str> {
    if !matches!(
        path.extension().and_then(|x| x.to_str()),
        Some("py" | "pyi")
    ) {
        return rust_file_module(path);
    }
    match path.file_stem()?.to_str()? {
        "__init__" => path.parent()?.file_name()?.to_str(),
        name => Some(name),
    }
}

impl Function {
    pub fn matches_target(&self, path: &Path, target: &str) -> bool {
        if self.name == target {
            return true;
        }
        let Some((owner, name)) = target.rsplit_once('.') else {
            return false;
        };
        !owner.is_empty()
            && name == self.name
            && (self.owner == owner || (self.owner.is_empty() && file_module(path) == Some(owner)))
    }
}
impl Call {
    pub fn legacy_receiver_language(&self) -> Option<&'static str> {
        match self.receiver {
            Receiver::TraitMethod(_, _)
            | Receiver::Typed(_)
            | Receiver::Inferred(_, Frontend::Rust) => Some("rust"),
            Receiver::Inferred(_, Frontend::Python) => Some("python"),
            Receiver::Inferred(_, Frontend::TypeScript) => Some("typescript"),
            _ => None,
        }
    }
}
