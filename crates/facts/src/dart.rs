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
    pub mixins: BTreeMap<String, Vec<String>>,
    pub interfaces: BTreeMap<String, Vec<String>>,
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
    Generic(usize),
    Declared {
        library: String,
        name: String,
    },
}
