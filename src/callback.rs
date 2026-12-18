//! Conservative Python callback hints. Only handle simple positional calls.
//! A reference in a receiver is evidence of a possible invocation, not runtime proof.
use super::*;

fn argument(line: &str, name: &str) -> Option<(usize, usize)> {
    let (head, tail) = line.split_once('(')?;
    let args = tail.strip_suffix(')')?;
    if args.contains(['(', ')', '=', '*', '\'', '"', '[', '{']) {
        return None;
    }
    let index = args.split(',').position(|arg| arg.trim() == name)?;
    let method = head.rsplit('.').next()?;
    if method.is_empty() || !method.chars().all(|c| c.is_alphanumeric() || c == '_') {
        return None;
    }
    Some((
        head[..head.len() - method.len()].encode_utf16().count(),
        index,
    ))
}

fn parameter(signature: &str, index: usize) -> Option<(String, usize)> {
    let (head, tail) = signature.split_once("def ")?;
    let (func, args) = tail.split_once('(')?;
    let mut offset = head.len() + 4 + func.len() + 1;
    let mut depth = 0;
    let mut slot = 0;
    for (i, ch) in args.char_indices() {
        match ch {
            '[' | '(' => depth += 1,
            ']' | ')' if depth > 0 => depth -= 1,
            ',' | ')' if depth == 0 => {
                let field = &signature[offset..head.len() + 4 + func.len() + 1 + i];
                let param = field.trim_start().split([':', '=', ' ']).next()?;
                if param.starts_with('*') {
                    return None;
                }
                if !matches!(param, "self" | "cls") {
                    if slot == index {
                        let pos = offset + field.len() - field.trim_start().len();
                        return Some((param.into(), signature[..pos].encode_utf16().count()));
                    }
                    slot += 1;
                }
                if ch == ')' {
                    break;
                }
                offset += field.len() + 1;
            }
            _ => {}
        }
    }
    None
}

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
        let Some(dest) = def["uri"].as_str() else {
            return Ok(vec![]);
        };
        if !Url::parse(dest)?
            .to_file_path()
            .is_ok_and(|p| p.starts_with(&self.root))
        {
            return Ok(vec![]);
        }
        let n = def["range"]["start"]["line"]
            .as_u64()
            .context("invalid callback definition")? as usize;
        let signature = self
            .source(dest)?
            .lines()
            .nth(n)
            .context("missing receiver")?;
        let Some((param, char_index)) = parameter(signature, index) else {
            return Ok(vec![]);
        };
        let refs=self.server.call("textDocument/references",json!({"textDocument":{"uri":dest},"position":{"line":n,"character":char_index},"context":{"includeDeclaration":false}}))?;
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

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn simple_callback_maps_only_positional_arguments() {
        assert_eq!(argument("    store.put(x, work)", "work"), Some((10, 1)));
        assert_eq!(argument("store.put(x, work())", "work"), None);
        assert_eq!(argument("store.put(x, cb=work)", "work"), None);
        assert_eq!(
            parameter("def put(self, x: tuple[int,int], cb: Callable):", 1),
            Some(("cb".into(), 33))
        );
        assert_eq!(parameter("def put(self, x, *, cb):", 1), None);
    }
}
