use super::*;
#[cfg(feature = "python-lsp")]
use codegraph::callback::{argument, parameter_at};
#[cfg(not(feature = "python-lsp"))]
impl Project {
    pub fn callback(&mut self, _: &str, _: &str, _: usize) -> Result<Vec<(String, String)>> {
        Ok(Vec::new())
    }
}
#[cfg(feature = "python-lsp")]
impl Project {
    pub fn callback(&mut self, name: &str, uri: &str, row: usize) -> Result<Vec<(String, String)>> {
        let line = self
            .source(uri)?
            .lines()
            .nth(row)
            .context("missing callback line")?;
        let Some((col, index)) = argument(line, name) else {
            return Ok(vec![]);
        };
        let defs = self.server.call(
            "textDocument/definition",
            json!({"textDocument":{"uri":uri},"position":{"line":row,"character":col}}),
        )?;
        let def = match defs.as_array().map(Vec::as_slice) {
            Some([d]) => d,
            None => &defs,
            _ => return Ok(vec![]),
        };
        let (uri, pos) = query::definition_site(def);
        let Some(dest) = uri.as_str() else {
            return Ok(vec![]);
        };
        if self.excluded_uri(dest)
            || !Url::parse(dest)?
                .to_file_path()
                .is_ok_and(|p| p.starts_with(&self.root))
        {
            return Ok(vec![]);
        }
        let n = pos["line"]
            .as_u64()
            .context("invalid callback definition")? as usize;
        let signature = self
            .source(dest)?
            .lines()
            .skip(n)
            .take(64)
            .take_while(|line| line.len() <= 4096)
            .collect::<Vec<_>>()
            .join("\n");
        let Some((param, delta, char_index)) = parameter_at(&signature, index) else {
            return Ok(vec![]);
        };
        let refs=self.server.call("textDocument/references",json!({"textDocument":{"uri":dest},"position":{"line":n+delta,"character":char_index},"context":{"includeDeclaration":false}}))?;
        let mut hints = vec![];
        for r in refs.as_array().into_iter().flatten() {
            if r["uri"] != dest {
                continue;
            }
            let pos = &r["range"]["start"];
            let (site, text) = self.site(dest, pos)?;
            if text.starts_with(&format!("{param}(")) {
                hints.push((site, text));
            }
        }
        Ok(hints)
    }
}
