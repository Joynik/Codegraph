use super::*;
#[derive(Default, Clone, Serialize, Deserialize)]
pub struct Data {
    pub targets: Vec<Build>,
    pub imports: Vec<String>,
    pub properties: Vec<usize>,
    pub params: Vec<Vec<Parameter>>,
    pub calls: BTreeMap<u64, Arguments>,
    pub parents: BTreeMap<String, Vec<String>>,
}
#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Build {
    pub name: String,
    pub roots: Vec<PathBuf>,
    pub dependencies: Vec<String>,
}
#[derive(Clone, Serialize, Deserialize)]
pub struct Parameter(pub String, pub String, pub bool);
#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Arguments(pub Vec<(String, String)>);
