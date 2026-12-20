use super::*;
#[derive(Serialize, Deserialize, Default)]
pub struct ConfigFile {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub commands: Vec<crate::build::Fact>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub build_links: Vec<Relation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dart_package: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub targets: Vec<crate::swift::Build>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub package: Option<crate::cargo::Package>,
    pub aliases: BTreeMap<String, Vec<String>>,
    pub base: Option<String>,
    pub parents: Vec<String>,
    pub has_paths: bool,
    pub sites: BTreeMap<String, (usize, usize)>,
}
impl ConfigFile {
    pub fn mappings(&self) -> impl Iterator<Item = (&str, usize, usize)> {
        self.sites.iter().map(|(k, &(l, c))| (k.as_str(), l, c))
    }
}
