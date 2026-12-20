//! Conservative Python callback hints. Only handle simple positional calls.
//! A reference in a receiver is evidence of a possible invocation, not runtime proof.
use super::*;

use tree_sitter::Node;

fn column(text: &str, node: Node) -> usize {
    let end = node.start_byte();
    text[end - node.start_position().column..end]
        .encode_utf16()
        .count()
}

fn argument(line: &str, name: &str) -> Option<(usize, usize)> {
    let tree = codegraph::parse_source(Path::new("callback.py"), line).ok()??;
    let mut matches = line.match_indices(name).filter_map(|(at, _)| {
        let arg = tree
            .root_node()
            .named_descendant_for_byte_range(at, at + name.len())?;
        if arg.kind() != "identifier" || arg.byte_range() != (at..at + name.len()) {
            return None;
        }
        let args = arg.parent()?;
        if args.kind() != "argument_list" || args.has_error() {
            return None;
        }
        let fun = args.parent()?.child_by_field_name("function")?;
        let method = match fun.kind() {
            "attribute" => fun.child_by_field_name("attribute")?,
            "identifier" => fun,
            _ => return None,
        };
        let mut cursor = args.walk();
        let mut slot = 0;
        for child in args.named_children(&mut cursor) {
            if child == arg {
                return Some((column(line, method), slot));
            }
            match child.kind() {
                "comment" => continue,
                "keyword_argument" | "list_splat" | "dictionary_splat" => return None,
                _ => slot += 1,
            }
        }
        None
    });
    let first = matches.next()?;
    matches.next().is_none().then_some(first)
}

fn parameter_at(signature: &str, index: usize) -> Option<(String, usize, usize)> {
    let tree = codegraph::parse_source(Path::new("callback.py"), signature).ok()??;
    let def = tree.root_node().named_child(0)?;
    if def.kind() != "function_definition" {
        return None;
    }
    let args = def.child_by_field_name("parameters")?;
    if args.has_error() {
        return None;
    }
    let mut cursor = args.walk();
    let mut slot = 0;
    for child in args.named_children(&mut cursor) {
        let id = match child.kind() {
            "comment" | "positional_separator" => continue,
            "identifier" => child,
            "typed_parameter" => child.named_child(0)?,
            "default_parameter" | "typed_default_parameter" => child.child_by_field_name("name")?,
            _ => return None,
        };
        if id.kind() != "identifier" {
            return None;
        }
        let name = &signature[id.byte_range()];
        if matches!(name, "self" | "cls") {
            continue;
        }
        if slot == index {
            return Some((name.into(), id.start_position().row, column(signature, id)));
        }
        slot += 1;
    }
    None
}
#[cfg(test)]
fn parameter(text: &str, index: usize) -> Option<(String, usize)> {
    parameter_at(text, index).map(|(name, _, col)| (name, col))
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

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn trailing_comment_and_nested_defaults_preserve_slots() {
        assert_eq!(argument("put(x, work)  # queue", "work"), Some((0, 1)));
        let text = "def put(opts={'key': 'a,b'}, cb=None):";
        assert_eq!(
            parameter(text, 1),
            Some(("cb".into(), text.find("cb").unwrap()))
        );
        assert_eq!(argument("put(*args, work)", "work"), None);
    }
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
