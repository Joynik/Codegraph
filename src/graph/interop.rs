//! Cross-language evidence is separate from the call graph. Rebuild edges
//! from stored endpoint facts on every link, including incremental refreshes.
use super::*;
mod collect;
pub(super) use collect::observe;
mod link;
pub(super) use link::link;

pub(super) const LIMIT: usize = 512;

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

pub(super) struct Artifact {
    pub file: usize,
    pub line: usize,
    pub kind: &'static str,
    pub name: String,
    pub inputs: Vec<usize>,
}
#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Endpoint {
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
