//! Persisted language and bridge records. No dependency on a parser or resolver.
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, path::PathBuf};
pub mod build;
pub mod cargo;
pub mod dart;
pub mod dom;
pub mod ffi;
pub mod swift;

#[derive(Default, Serialize, Deserialize, Clone)]
pub struct LanguageData {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dom: Option<Box<crate::dom::Data>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dart_imports: Vec<crate::dart::Import>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub swift: Option<Box<crate::swift::Data>>,
}
pub mod config;
