use super::*;
#[derive(Clone, Serialize, Deserialize)]
pub struct Fact {
    pub site: (usize, usize),
    pub action: Action,
    pub scope: Scope,
}
#[derive(Clone, Serialize, Deserialize)]
pub enum Scope {
    Project,
    OutputDirectory,
    Binding(usize),
}
impl Scope {
    pub fn key(&self, file: Option<usize>) -> (u8, Option<usize>, usize) {
        match self {
            Self::Project => (0, None, 0),
            Self::OutputDirectory => (1, None, 0),
            Self::Binding(at) => (2, file, *at),
        }
    }
}
#[derive(Clone, Serialize, Deserialize)]
pub enum Action {
    Compile {
        compiler: String,
        inputs: Vec<PathBuf>,
        output: Option<String>,
    },
    Embed(String),
    Launch(String),
}
