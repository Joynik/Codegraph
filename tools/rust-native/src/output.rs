//! The standalone stream includes every site. The host accepts only known coordinates.
use anyhow::{Result, ensure};
use codegraph_api::{NATIVE_PROTOCOL, NativeDelta, NativeInput, Point, Source};
use std::{
    collections::{BTreeMap, HashMap},
    io::Write,
    path::Path,
};

pub struct Output<W> {
    writer: W,
    pub graph: Option<codegraph_api::NativeGraph>,
    prepared: Option<Prepared>,
}

struct Prepared {
    sources: HashMap<std::path::PathBuf, (usize, Source)>,

    calls: BTreeMap<Point, Point>,
}

impl<W: Write> Output<W> {
    pub fn new(writer: W, request: Option<NativeInput>) -> Result<Self> {
        let prepared = if let Some(request) = request {
            ensure!(
                request.version == NATIVE_PROTOCOL,
                "incompatible native protocol"
            );
            let mut sources = HashMap::new();
            for (i, mut source) in request.sources.into_iter().enumerate() {
                source.defs.sort_unstable();
                ensure!(
                    sources.insert(source.path.clone(), (i, source)).is_none(),
                    "duplicate source"
                );
            }
            Some(Prepared {
                sources,
                calls: BTreeMap::new(),
            })
        } else {
            None
        };
        Ok(Self {
            writer,
            prepared,
            graph: None,
        })
    }
    pub fn file(&mut self, i: usize, path: &Path) -> Result<()> {
        if self.graph.is_some() {
            return Ok(());
        }
        if self.prepared.is_none() {
            serde_json::to_writer(&mut self.writer, &("file", i, path))?;
            writeln!(self.writer)?;
        }
        Ok(())
    }
    pub fn definition(&mut self, d: Point) -> Result<()> {
        if self.graph.is_some() {
            return Ok(());
        }
        if self.prepared.is_none() {
            serde_json::to_writer(&mut self.writer, &("def", d))?;
            writeln!(self.writer)?;
        }
        Ok(())
    }
    pub fn site(
        &mut self,
        caller: Point,
        site: Point,
        dest: Option<Point>,
        files: &[(std::path::PathBuf, ra_ap_ide::FileId)],
    ) -> Result<()> {
        if let Some(g) = &mut self.graph {
            g.workspaces
                .last_mut()
                .unwrap()
                .sites
                .push((caller, site, dest));
        } else if let Some(p) = &mut self.prepared {
            let Some((target, y, x)) = dest else {
                return Ok(());
            };
            let Some(&(src, ref source)) = p.sources.get(&files[site.0].0) else {
                return Ok(());
            };
            let Some(&(dst, ref definition)) = p.sources.get(&files[target].0) else {
                return Ok(());
            };
            if source.calls.contains(&(site.1, site.2))
                && definition.defs.binary_search(&(y, x)).is_ok()
            {
                ensure!(
                    p.calls.insert((src, site.1, site.2), (dst, y, x)).is_none(),
                    "duplicate native site"
                );
            }
        } else {
            serde_json::to_writer(&mut self.writer, &("site", caller, site, dest))?;
            writeln!(self.writer)?;
        }
        Ok(())
    }
    pub fn finish(mut self) -> Result<()> {
        if let Some(g) = self.graph {
            serde_json::to_writer(&mut self.writer, &g)?;
        } else if let Some(p) = self.prepared {
            serde_json::to_writer(
                &mut self.writer,
                &NativeDelta {
                    version: NATIVE_PROTOCOL,
                    calls: p.calls.into_iter().collect(),
                },
            )?;
        }
        self.writer.flush()?;
        Ok(())
    }
}
