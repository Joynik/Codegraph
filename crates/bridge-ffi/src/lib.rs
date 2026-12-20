//! Cross-language evidence is separate from the call graph. Rebuild edges
//! from stored endpoint facts on every link, including incremental refreshes.
use codegraph_api::single;
use codegraph_bridge_build as compilation;
use codegraph_languages::language;
use codegraph_syntax as extract;
pub use compilation::Artifact;
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};
mod collect;
pub use collect::observe;
mod link;
pub use link::link;

pub const LIMIT: usize = 512;

pub fn kind(k: &str) -> bool {
    matches!(
        k,
        "wire-schema"
            | "process-entry"
            | "process-arg"
            | "file-transfer"
            | "file-candidate"
            | "ffi-symbol"
            | "unix-socket"
            | "stdio"
    )
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Endpoint {
    line: usize,
    column: usize,
    role: Role,
}
#[derive(Clone, Serialize, Deserialize)]
enum Role {
    Export(String),
    Import(String),
    Listen(u128),
    Connect(u128),
    Write(u128),
    Read(u128),
    Input,
    Output,
    Entry,
    Arg(usize),
    Decode(String),
    PersistJson,
    Schema {
        name: String,
        keys: Vec<String>,
        flatten: Vec<String>,
        encode: bool,
    },
    Start {
        target: Target,
        args: Vec<(usize, usize)>,
        input: bool,
        output: bool,
    },
}
#[derive(Clone, Serialize, Deserialize)]
enum Target {
    Script(PathBuf),
    Bundle(Vec<(usize, usize)>),
    Compiled,
}

pub trait Inputs {
    fn count(&self) -> usize;
    fn path(&self, file: usize) -> &Path;
    fn endpoints(&self, file: usize) -> &[Endpoint];
    fn config(&self, path: &Path) -> bool;
    fn installed(
        &self,
        file: usize,
        line: usize,
        sites: &[(usize, usize)],
        artifact: usize,
    ) -> bool;
}
pub use link::{Edge, Edges};
