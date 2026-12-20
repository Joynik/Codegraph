//! Checked storage and atomic publication of disposable semantic records.
use anyhow::{Result, ensure};
use std::{
    fs,
    io::{Read, Write},
    os::unix::fs::OpenOptionsExt,
    path::Path,
};
pub const LIMIT: u64 = 48 * 1024 * 1024;
pub fn decode<T: serde::de::DeserializeOwned>(file: &Path) -> Result<T> {
    let f = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(file)?;
    ensure!(f.metadata()?.is_file(), "invalid semantic file");
    let mut bytes = Vec::new();
    f.take(LIMIT + 1).read_to_end(&mut bytes)?;
    ensure!(
        (8..=LIMIT as usize).contains(&bytes.len()),
        "invalid layer size"
    );
    let (check, data) = bytes.split_at(8);
    ensure!(
        xxhash_rust::xxh3::xxh3_64(data).to_le_bytes() == check,
        "invalid semantic checksum"
    );
    Ok(serde_json::from_slice(data)?)
}
pub fn publish(
    dir: &Path,
    file: &Path,
    bytes: &[u8],
    lock: bool,
    validate: impl FnOnce() -> Result<()>,
) -> Result<()> {
    ensure!(
        bytes.len() + 8 <= LIMIT as usize,
        "semantic layer too large"
    );
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    tmp.write_all(&xxhash_rust::xxh3::xxh3_64(bytes).to_le_bytes())?;
    tmp.write_all(bytes)?;
    // Serialization can be slow. Revalidate under the same short publication
    // lock as the syntax writer, without holding it during LSP work.
    let _guard = if lock {
        let dir = fs::File::open(dir)?;
        dir.lock()?;
        Some(dir)
    } else {
        None
    };
    validate()?;
    tmp.persist(file)?;
    Ok(())
}

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

use anyhow::Context;
use codegraph_core::graph::{Graph, Id};
use serde::{Deserialize, Serialize};
use std::{collections::HashMap, path::PathBuf};
#[derive(Serialize, Deserialize, Clone, Debug, Hash, PartialEq, Eq)]
pub struct Point(pub PathBuf, pub usize, pub usize);
impl Point {
    pub fn of(g: &Graph, id: Id) -> Self {
        let f = g.function(id);
        Self(g.files[id.0].path.clone(), f.line, f.col)
    }
}
impl Point {
    pub fn site(&self) -> String {
        format!("{}:{}:{}", self.0.display(), self.1, self.2)
    }
    pub fn line(&self, base: &Path) -> Result<String> {
        let text = codegraph_project::source::read(base, &base.join(&self.0))?;
        Ok(text
            .lines()
            .nth(self.1.checked_sub(1).context("invalid row")?)
            .context("missing row")?
            .to_owned())
    }
}
/// Apply evidence only to the requested language and preserve displaced syntax targets.
pub fn overlay(
    graph: &mut Graph,
    calls: &[(Point, Point)],
    direct_only: bool,
    accepts: impl Fn(&Path) -> bool,
) {
    let ids: HashMap<_, _> = graph
        .definitions()
        .filter(|(id, _)| accepts(&graph.files[id.0].path))
        .map(|(id, _)| (Point::of(graph, id), id))
        .collect();
    let calls: HashMap<_, _> = calls
        .iter()
        .filter_map(|(site, to)| Some((site, *ids.get(to)?)))
        .collect();
    graph.invalidate_reverse();
    for m in &mut graph.files {
        if !accepts(&m.path) {
            continue;
        }
        let mut site = Point(m.path.clone(), 0, 0);
        for f in &mut m.functions {
            for c in &mut f.calls {
                if direct_only && c.callback {
                    continue;
                }
                site.1 = c.line;
                site.2 = c.col;
                if let Some(id) = calls.get(&site) {
                    c.displaced = c.to.filter(|prior| prior != id).map(Box::new);
                    c.confirmed = true;
                    c.to = Some(*id)
                }
            }
        }
    }
}

use std::collections::BTreeMap;
#[derive(Default, Serialize, Deserialize)]
pub struct Layer {
    // A partial layer lists only declarations with a complete references response.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub partial: Option<Vec<Point>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[serde(rename = "swift")]
    pub layout: Option<Layout>,
    pub key: u64,
    pub settings: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offline: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub occurrences: Option<Coverage>,
    pub definitions: Vec<Point>,
    pub references: Option<Vec<(Point, Point, bool)>>,
    pub calls: Vec<(Point, Point)>,
}
#[derive(Default, Serialize, Deserialize)]
pub struct Coverage {
    pub declarations: usize,
    pub lookups: usize,
    pub unique: usize,
    pub matched_declarations: usize,
}
type Position = (usize, usize);
#[derive(Serialize, Deserialize)]
pub struct File {
    pub raw: u128,
    pub syntax: Option<u128>,
    pub positions: Vec<Position>,
}

#[derive(Serialize, Deserialize)]
pub struct Layout {
    pub scope: u64,
    pub files: BTreeMap<PathBuf, File>,
}

impl Layer {
    pub fn into_call_sites(self) -> impl Iterator<Item = (PathBuf, usize, usize)> {
        self.calls
            .into_iter()
            .map(|(Point(file, line, col), _)| (file, line, col))
    }
}
