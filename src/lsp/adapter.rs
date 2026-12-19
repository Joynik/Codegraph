use super::*;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Adapter {
    RustAnalyzer,
    Generic,
}
impl Adapter {
    pub fn for_language(language: &str) -> Self {
        if language == "rust" {
            Self::RustAnalyzer
        } else {
            Self::Generic
        }
    }
    pub fn waits_for_status(self) -> bool {
        self == Self::RustAnalyzer
    }
    pub fn options(self) -> Value {
        if self == Self::RustAnalyzer {
            json!({"checkOnSave":false,"cargo":{"buildScripts":{"enable":false}},"procMacro":{"enable":false}})
        } else {
            Value::Null
        }
    }
}
