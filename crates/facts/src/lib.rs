//! Persisted language and bridge records. No dependency on a parser or resolver.
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, path::PathBuf};
pub mod build;
pub mod cargo;
pub mod dart;
pub mod dom;
pub mod ffi;
pub mod swift;
