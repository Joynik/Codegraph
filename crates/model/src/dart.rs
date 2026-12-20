use super::*;
#[derive(Serialize, Deserialize, Clone)]
pub struct Import {
    pub uri: String,
    pub alias: String,
    pub spec: String,
    #[serde(skip)]
    pub path: Option<PathBuf>,
}
