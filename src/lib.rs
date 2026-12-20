//! Compatibility facade for clients of the original library.
use anyhow::{Context, Result, ensure};
pub use codegraph_core::*;
use std::{
    fs,
    path::{Path, PathBuf},
};
mod index;
pub use index::{Generation, Index};
