//! Reuse only a published generation synchronized by this same LSP connection.
//! A file stamp alone never proves that another file did not add a caller.
use super::*;

pub(crate) struct Delta {
    key: u64,
    scope: u64,
    edits: HashMap<PathBuf, Option<Leaf>>,
}

struct Leaf {
    name: String,
    added: bool,
    uses: Vec<(usize, usize)>,
}

// Only independent top-level functions at the end of a file preserve all
// pre-existing positions. Exclude imports, attributes, nested scopes, member
// access, macros and expressions with non-local or implicit name resolution.
fn leaf(path: &Path, before: &str, after: &str) -> Option<Leaf> {
    let added = before.len() < after.len();
    let (short, long) = if added {
        (before, after)
    } else {
        (after, before)
    };
    if !long.starts_with(short) || !short.ends_with('\n') {
        return None;
    }
    let tree = codegraph::parse_source(path, long).ok()??;
    let root = tree.root_node();
    if root.has_error() {
        return None;
    }
    let last = root.named_child(root.named_child_count().checked_sub(1)?.try_into().ok()?)?;
    if !matches!(
        last.kind(),
        "function_item" | "function_definition" | "function_declaration"
    ) || last.start_position().column != 0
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
                "parameters"
                | "formal_parameters"
                | "block"
                | "statement_block"
                | "return_statement"
                | "expression_statement"
                | "call"
                | "call_expression"
                | "arguments"
                | "argument_list"
                | "let_declaration"
                | "integer"
                | "integer_literal"
                | "number"
                | "boolean_literal"
                | "true"
                | "false"
                | "pass_statement"
                | "none"
                | "unit_expression" => {}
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

type Sites<'a> = HashMap<&'a Point, Vec<(&'a Point, bool)>>;

impl Delta {
    pub(super) fn published(key: u64, scope: u64) -> Self {
        Self {
            key,
            scope,
            edits: HashMap::new(),
        }
    }
    pub(crate) fn record(&mut self, path: &Path, before: &str, after: &str) -> Option<()> {
        if self.edits.len() >= 16 || self.edits.contains_key(path) {
            return None;
        }
        let old = before.trim_end_matches('\n');
        let new = after.trim_end_matches('\n');
        let edit = if old == new && before.ends_with('\n') && after.ends_with('\n') {
            None
        } else {
            // Compare at a complete line boundary, ignoring only extra final empty lines.
            let end = |s: &str| (s.trim_end_matches('\n').len() + 1).min(s.len());
            Some(leaf(path, &before[..end(before)], &after[..end(after)])?)
        };
        self.edits.insert(path.to_owned(), edit);
        Some(())
    }

    pub(super) fn reusable<'a>(
        &self,
        base: &Path,
        index: &Index,
        lang: &str,
        old: &'a Layer,
        project: &mut Project,
    ) -> Option<Sites<'a>> {
        if self.key != old.key
            || self.scope != index.semantic_scope(lang)
            || self.edits.is_empty()
            || !index.skipped().is_empty()
        {
            return None;
        }
        let graph = index.graph().ok()?;
        let mut changed = HashSet::new();
        for (path, edit) in &self.edits {
            let relative = path.strip_prefix(base).ok()?;
            let module = graph
                .files
                .iter()
                .find(|m| m.path == relative && !m.incomplete)?;
            let Some(edit) = edit else { continue };
            // Ask the same server about new identifiers. Even a bare name
            // can resolve through an import or alias in another module.
            if edit.added {
                let uri = uri_of(path).ok()?;
                for &(line, character) in &edit.uses {
                    let params = location(&uri, &json!({"line":line,"character":character}));
                    let reply = project
                        .server
                        .call("textDocument/definition", params)
                        .ok()?;
                    let target = match reply.as_array().map(Vec::as_slice) {
                        Some([one]) => one,
                        Some(_) => return None,
                        None => &reply,
                    };
                    let (to, pos) = definition_site(target);
                    if to.as_str() != Some(uri.as_str()) {
                        return None;
                    }
                    // A same-document import binding is not a local definition.
                    let row = u32::try_from(pos["line"].as_u64()?).ok()? as usize;
                    let col = usize::try_from(pos["character"].as_u64()?).ok()?;
                    let text = project.source_line(&uri, row).ok()?;
                    if !module
                        .functions
                        .iter()
                        .any(|f| f.line == row + 1 && utf16(text, f.col).ok() == Some(col))
                    {
                        return None;
                    }
                }
            }
            let mut occurrences = 0;
            let mut budget = codegraph::source::budget();
            index
                .visit(base, &edit.name, &mut |file| {
                    if language(file) == Some(lang) {
                        let text = codegraph::source::read(base, file)?;
                        budget = budget
                            .checked_sub(text.len() as u64)
                            .context("delta input limit")?;
                        occurrences += text.matches(&edit.name).count();
                        ensure!(occurrences <= usize::from(edit.added), "shared binding");
                    }
                    Ok(())
                })
                .ok()?;
            if occurrences != usize::from(edit.added) {
                return None;
            }
            changed.insert(relative);
        }
        let refs = old.references.as_ref()?;
        let mut keep: HashMap<_, Vec<_>> = old
            .definitions
            .iter()
            .filter(|p| !changed.contains(p.0.as_path()))
            .map(|p| (p, Vec::new()))
            .collect();
        for (site, target, test) in refs {
            if changed.contains(site.0.as_path()) {
                keep.remove(target);
            } else if let Some(items) = keep.get_mut(target) {
                items.push((site, *test));
            }
        }
        Some(keep)
    }
}

#[test]
fn incremental_edits_require_stable_coordinates_and_simple_bindings() {
    let cases = [
        (
            "a.py",
            "def work(): pass\n",
            "def another(): return work()\n",
            "@decorator\ndef another(): pass\n",
        ),
        (
            "a.ts",
            "function work() {}\n",
            "function another() { return work(); }\n",
            "export function another() {}\n",
        ),
        (
            "a.rs",
            "fn work() {}\n",
            "fn another() { work(); }\n",
            "fn another() { generated!(); }\n",
        ),
    ];
    for (file, old, simple, complex) in cases {
        let file = Path::new(file);
        let new = format!("{old}{simple}");
        assert!(
            leaf(file, old, &new).is_some_and(|x| x.added && x.uses.len() == 1),
            "{file:?}"
        );
        assert!(leaf(file, &new, old).is_some_and(|x| !x.added));
        assert!(leaf(file, old, &format!("{old}{complex}")).is_none());
        assert!(leaf(file, old, &format!("{simple}{old}")).is_none());
    }
}
