use super::*;
#[derive(Default, Serialize, Deserialize)]
pub struct Package {
    pub name: String,
    /// Direct package names, including registry dependencies and renamed crates.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub direct_packages: Vec<String>,
    pub dependencies: BTreeMap<String, Dependency>,
    pub development: BTreeMap<String, Dependency>,
    pub dev_roots: Vec<PathBuf>,
    pub benches: bool,
    pub examples: bool,
    pub workspace: Option<BTreeMap<String, Dependency>>,
    pub library: Option<(String, PathBuf)>,
    pub roots: Vec<PathBuf>,
    pub bins: bool,
    pub tests: bool,
    pub features: BTreeMap<String, bool>,
}
#[derive(Serialize, Deserialize)]
pub struct Dependency {
    pub package: String,
    pub path: Option<PathBuf>,
    pub inherited: bool,
}
