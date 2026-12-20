use super::*;
#[derive(Default, Serialize, Deserialize)]
pub struct Package {
    pub name: String,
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
/// File-based Rust module qualifier for free functions.
pub fn rust_file_module(path: &std::path::Path) -> Option<&str> {
    if path.extension()? != "rs" {
        return None;
    }
    match path.file_stem()?.to_str()? {
        "mod" => path.parent()?.file_name()?.to_str(),
        "main" | "lib" => None,
        stem => Some(stem),
    }
}
