use super::*;
#[derive(Serialize, Deserialize, Clone)]
pub struct Import {
    pub uri: String,
    pub alias: String,
    pub spec: String,
    #[serde(skip)]
    pub path: Option<PathBuf>,
}

/// Ordered supertypes and the library namespace for this graph generation.
#[derive(Default, Serialize, Deserialize, Clone)]
pub struct Scope {
    /// Lexical block of each local function, indexed by its module-local ID.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub local_blocks: Vec<(usize, Block)>,
    pub mixins: BTreeMap<String, Vec<Mixin>>,
    pub interfaces: BTreeMap<String, Vec<String>>,
    /// Fingerprint of the installed packages and the requested public names.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external_key: Option<u64>,
    /// Public signatures, keyed by import URI and symbol. Never store host paths.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub external: BTreeMap<String, BTreeMap<String, External>>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub bounds: BTreeMap<String, Vec<String>>,
    /// File IDs are rebuilt after part validation, including on incremental edits.
    #[serde(skip)]
    pub symbols: std::collections::HashMap<String, Vec<usize>>,
}

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
pub enum External {
    Class {
        library: String,
        /// Member names and declared result types, including named constructors.
        members: BTreeMap<String, String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        parameters: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        base: Option<Mixin>,
        /// Method name, named argument and the positional types of its closure.
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        callbacks: BTreeMap<String, BTreeMap<String, Vec<String>>>,
    },
    Function {
        library: String,
        /// Positional argument, closure parameter, then its type.
        callbacks: Vec<(usize, Vec<Parameter>)>,
    },
}

#[derive(Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub enum Parameter {
    #[default]
    Unknown,
    Generic {
        index: usize,
        inputs: Vec<Input>,
    },
    Declared {
        library: String,
        name: String,
    },
}

/// A formal parameter that supplies a generic argument for a callback.
#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
pub enum Input {
    Value(usize),
    Factory(usize),
}

/// Arguments refer to names in the applying library, including host generics.
#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Mixin {
    pub name: String,
    pub arguments: Vec<String>,
}

#[derive(Clone, Copy, Serialize, Deserialize)]
pub struct Block {
    pub start: (usize, usize),
    pub end: (usize, usize),
}
