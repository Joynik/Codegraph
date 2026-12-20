//! Persistent snapshots and incremental publication.
use anyhow::{Context, Result, ensure};
use codegraph_core::*;
use std::{
    fs,
    path::{Path, PathBuf},
};
mod index;
pub use index::{Generation, Index};
