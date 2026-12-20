//! Fingerprint syntax without storing source. Keep token boundaries, whitespace
//! sensitivity of Swift operators and the entire contents of literals.
use codegraph_syntax::raw;
use std::hash::{Hash, Hasher};
use tree_sitter::Node;
use xxhash_rust::xxh3::Xxh3;

fn ordinary(line: &str) -> bool {
    line.is_empty() || line == "//" || line.starts_with("// ")
}

// Some valid Swift files have parser recovery nodes. For those, accept only
// whole comment/blank lines outside an otherwise byte-identical file.
fn edges(text: &str) -> Option<&str> {
    if text.contains("\"\"\"") || text.contains("#/") || !text.ends_with('\n') {
        return None;
    }
    let mut core = text;
    while let Some((line, rest)) = core.split_once('\n')
        && ordinary(line)
    {
        core = rest;
    }
    while let Some((rest, line)) = core.strip_suffix('\n')?.rsplit_once('\n')
        && ordinary(line)
    {
        core = &core[..rest.len() + 1];
    }
    core.ends_with("}\n").then_some(core)
}

pub fn fingerprint(text: &str, root: Node) -> Option<u128> {
    if text.contains('\r')
        || text.contains("#sourceLocation")
        || text.contains("#line")
        || text.contains("#column")
        || text.starts_with("#!")
    {
        return None;
    }
    let mut hash = Xxh3::new();
    root.has_error().hash(&mut hash);
    if root.has_error() {
        edges(text)?.hash(&mut hash);
        return Some(hash.digest128());
    }
    let mut last = 0;
    let mut cursor = root.walk();
    loop {
        let node = cursor.node();
        let kind = node.kind();
        let opaque = kind.contains("string") || kind.contains("regex");
        if kind == "comment" && ordinary(raw(text, node)) {
            // Leave the gap in place. The next token still sees a newline.
        } else {
            if kind.contains("macro") || kind.contains("directive") {
                return None;
            }
            node.kind_id().hash(&mut hash);
            if !opaque && cursor.goto_first_child() {
                continue;
            }
            let gap = text.get(last..node.start_byte())?;
            // Anything the grammar did not classify as a token must be
            // ordinary space, an ignored comment or a line break.
            if !gap
                .split('\n')
                .all(|s| ordinary(s.trim_start_matches([' ', '\t'])))
            {
                return None;
            }
            if last != 0 {
                (gap.is_empty(), gap.contains('\n')).hash(&mut hash);
            }
            raw(text, node).hash(&mut hash);
            last = node.end_byte();
        }
        while !cursor.goto_next_sibling() {
            if !cursor.goto_parent() {
                return Some(hash.digest128());
            }
            hash.write_u8(255);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn signature(source: &str) -> Option<u128> {
        let path = Path::new("Test.swift");
        assert_eq!(codegraph_languages::language(path), Some("swift"));
        let tree = codegraph_parser::parse(path, source).unwrap().unwrap();
        fingerprint(source, tree.root_node())
    }

    #[test]
    fn ignores_only_safe_gaps() {
        let base = signature("func f() {\n  g()\n}\n").unwrap();
        assert_eq!(
            signature("// title\nfunc f() {\n  // note\n\tg()\n}\n"),
            Some(base)
        );
        for changed in [
            "func f() {\n  h()\n}\n",
            "func f() { g()\n}\n",
            "/// docs\nfunc f() {\n  g()\n}\n",
            "func f() {\n  /* note */ g()\n}\n",
        ] {
            assert_ne!(signature(changed), Some(base));
        }
        assert_eq!(signature("let line = #line\n"), None);
        assert_eq!(signature("let x = 1\r\n"), None);
    }

    #[test]
    fn preserves_literals_and_operator_spacing() {
        for (before, after) in [
            ("let x = \"// a\"", "let x = \"// b\""),
            ("let x = a + b", "let x = a +b"),
        ] {
            assert_ne!(signature(after), Some(signature(before).unwrap()));
        }
    }
}
