use super::*;
#[derive(Clone, Serialize, Deserialize)]
pub struct Endpoint {
    pub line: usize,
    pub column: usize,
    pub role: Role,
}
#[derive(Clone, Serialize, Deserialize)]
pub enum Role {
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
pub enum Target {
    Script(PathBuf),
    Bundle(Vec<(usize, usize)>),
    Compiled,
}
