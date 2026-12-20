use std::path::Path;
pub struct Leaf {
    pub name: String,
    pub added: bool,
    pub uses: Vec<(usize, usize)>,
}

// Only independent top-level functions at the end of a file preserve all
// pre-existing positions. Exclude imports, attributes, nested scopes, member
// access, macros and expressions with non-local or implicit name resolution.
pub fn leaf(path: &Path, before: &str, after: &str) -> Option<Leaf> {
    let added = before.len() < after.len();
    let (short, long) = if added {
        (before, after)
    } else {
        (after, before)
    };
    if !long.starts_with(short) || !short.ends_with('\n') {
        return None;
    }
    let tree = super::parse(path, long).ok()??;
    let root = tree.root_node();
    if root.has_error() {
        return None;
    }
    let last = root.named_child(root.named_child_count().checked_sub(1)?.try_into().ok()?)?;
    let rules = codegraph_languages::source_rules(path);
    if rules.incremental_function != Some(last.kind())
        || last.start_position().column != 0
        || last.start_byte() < short.len()
        || !long[short.len()..last.start_byte()].trim().is_empty()
        || !long[last.end_byte()..].trim().is_empty()
    {
        return None;
    }
    let id = last.child_by_field_name("name")?;
    let name = &long[id.byte_range()];
    if name.len() < 3 || !name.is_ascii() || name.starts_with("__") || short.contains(name) {
        return None;
    }
    let mut uses = Vec::new();
    let mut cursor = last.walk();
    loop {
        let node = cursor.node();
        if node != last && node.is_named() {
            match node.kind() {
                "identifier" => {
                    let word = &long[node.byte_range()];
                    if !word.is_ascii() || word.contains('\\') || uses.len() >= 64 {
                        return None;
                    }
                    if node != id {
                        let pos = node.start_position();
                        let line_start = node.start_byte() - pos.column;
                        uses.push((
                            pos.row,
                            long[line_start..node.start_byte()].encode_utf16().count(),
                        ));
                    }
                }
                kind if rules.incremental_nodes.contains(&kind) => {}
                _ => return None,
            }
        }
        if cursor.goto_first_child() {
            continue;
        }
        while !cursor.goto_next_sibling() {
            if !cursor.goto_parent() {
                return Some(Leaf {
                    name: name.into(),
                    added,
                    uses,
                });
            }
        }
    }
}
