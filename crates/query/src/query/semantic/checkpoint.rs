//! Private restart state. Readers of the published graph never see this file.
use super::*;
use std::time::{Duration, Instant};

pub(super) type References = Vec<(Point, Point, bool)>;
pub(super) struct Checkpoint {
    pub file: PathBuf,
    next: Instant,
}
impl Checkpoint {
    pub fn new(base: &Path, root: &Path, lang: &str) -> Result<Self> {
        Self::new_with_kind(base, root, lang, "pending")
    }
    pub fn new_with_kind(base: &Path, root: &Path, lang: &str, kind: &str) -> Result<Self> {
        Ok(Self {
            file: layer_path(base, root, lang, kind)?,
            next: Instant::now() + Duration::from_secs(15),
        })
    }
    pub fn load(&self, layer: &Layer) -> Option<(Layer, usize, References)> {
        let (saved, cursor, extra): (Layer, usize, References) = decode(&self.file).ok()?;
        (saved.key == layer.key
            && saved.settings == layer.settings
            && saved.references.is_some() == layer.references.is_some())
        .then_some((saved, cursor, extra))
    }
    pub fn save(
        &mut self,
        layer: &Layer,
        cursor: usize,
        extra: &References,
        force: bool,
    ) -> Result<()> {
        if !force && Instant::now() < self.next {
            return Ok(());
        }
        let bytes = serde_json::to_vec(&(layer, cursor, extra))?;
        ensure!(
            bytes.len() + 8 <= LIMIT as usize,
            "checkpoint exceeds memory budget"
        );
        let mut tmp =
            tempfile::NamedTempFile::new_in(self.file.parent().context("missing cache")?)?;
        tmp.write_all(&xxhash_rust::xxh3::xxh3_64(&bytes).to_le_bytes())?;
        tmp.write_all(&bytes)?;
        tmp.persist(&self.file)?;
        self.next = Instant::now() + Duration::from_secs(15);
        Ok(())
    }
}
