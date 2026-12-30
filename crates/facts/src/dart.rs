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
    /// File IDs are rebuilt after part validation, including on incremental edits.
    #[serde(skip)]
    pub symbols: std::collections::HashMap<String, Vec<usize>>,
}
