//! Invert definition lookups for servers where each reference search scans
//! the workspace. Only a unique, local LSP target can create a semantic edge.
use super::*;
use std::collections::BTreeSet;

#[derive(Default, Serialize, Deserialize)]
pub(super) struct Coverage {
    pub declarations: usize,
    pub lookups: usize,
    pub unique: usize,
    pub matched_declarations: usize,
}
type Positions = BTreeSet<(usize, usize)>;

fn identifiers(
    path: &Path,
    text: &str,
    names: &HashSet<&str>,
    sites: &mut Positions,
    kinds: &[&str],
) -> Result<()> {
    let tree = codegraph::parse_source(path, text)?.context("missing syntax tree")?;
    let mut cursor = tree.walk();
    loop {
        let n = cursor.node();
        if kinds.contains(&n.kind())
            && let Some(name) = text.get(n.byte_range())
            && names.contains(name.trim_start_matches("r#"))
        {
            let pos = n.start_position();
            let start = n.start_byte() - pos.column;
            sites.insert((pos.row + 1, text[start..n.start_byte()].chars().count() + 1));
        }
        if cursor.goto_first_child() {
            continue;
        }
        while !cursor.goto_next_sibling() {
            if !cursor.goto_parent() {
                return Ok(());
            }
        }
    }
}

pub(super) fn collect(
    p: &mut Project,
    base: &Path,
    g: &Graph,
    files: &HashSet<&Path>,
    layer: &mut Layer,
    pending: &mut checkpoint::Checkpoint,
    kinds: &[&str],
) -> Result<()> {
    let mut targets = HashMap::new();
    let mut names = HashSet::new();
    let mut budget = LIMIT as usize;
    for (id, f) in g
        .definitions()
        .filter(|(id, _)| files.contains(g.files[id.0].path.as_path()))
    {
        let target = Point::of(g, id);
        let uri = uri_of(&base.join(&target.0))?;
        let col = utf16(p.source_line(&uri, f.line - 1)?, f.col)?;
        names.insert(f.name.trim_start_matches("r#"));
        targets.insert((uri, f.line - 1, col), target.clone());
        layer.definitions.push(target);
    }
    layer.references = Some(Vec::new());
    let mut resume = 0;
    if let Some((saved, cursor, _)) = pending.load(layer)
        && saved.definitions == layer.definitions
    {
        resume = cursor;
        *layer = saved;
    }
    layer.occurrences.get_or_insert_default();
    for (site, to, _) in layer.references.iter().flatten() {
        budget = budget
            .checked_sub(site.0.as_os_str().len() + to.0.as_os_str().len() + 64)
            .context("semantic layer exceeds memory budget")?;
    }
    let mut cursor = 0;
    let extra = Vec::new();
    for m in g.files.iter().filter(|m| files.contains(m.path.as_path())) {
        let path = base.join(&m.path);
        let uri = p.open(&path)?;
        let calls: Positions = m
            .functions
            .iter()
            .flat_map(|f| f.calls.iter().map(|c| (c.line, c.col)))
            .collect();
        let mut sites = calls.clone();
        let declarations: Positions = m.functions.iter().map(|f| (f.line, f.col)).collect();
        sites.extend(&declarations);
        identifiers(&path, p.source(&uri)?, &names, &mut sites, kinds)?;
        for (line, col) in sites {
            if cursor < resume {
                cursor += 1;
                continue;
            }
            if cursor.is_multiple_of(1024) {
                pending.save(layer, cursor, &extra, false)?;
            }
            let ch = utf16(p.source_line(&uri, line - 1)?, col)?;
            let pos = json!({"line":line-1,"character":ch});
            let result = p
                .server
                .call("textDocument/definition", location(&uri, &pos));
            let reply = match result {
                Ok(reply) => reply,
                Err(e) => {
                    pending.save(layer, cursor, &extra, true)?;
                    return Err(e).context("resolving indexed occurrence");
                }
            };
            cursor += 1;
            let stats = layer.occurrences.get_or_insert_default();
            stats.lookups += 1;
            let declaration = declarations.contains(&(line, col));
            stats.declarations += usize::from(declaration);
            let one = match reply.as_array().map(Vec::as_slice) {
                Some([one]) => one,
                Some(_) => continue,
                None => &reply,
            };
            let (u, at) = definition_site(one);
            if u.is_string() && at["line"].is_u64() && at["character"].is_u64() {
                stats.unique += 1;
                stats.matched_declarations += usize::from(declaration);
            }
            if let (Some(u), Some(row), Some(offset)) =
                (u.as_str(), at["line"].as_u64(), at["character"].as_u64())
                && let Some(to) = targets.get(&(u.to_owned(), row as usize, offset as usize))
            {
                let from = Point(m.path.clone(), line, col);
                if from == *to {
                    continue;
                }
                let test = p.site(&uri, &pos)?.0.starts_with("[test] ");
                budget = budget
                    .checked_sub(from.0.as_os_str().len() + to.0.as_os_str().len() + 64)
                    .context("semantic layer exceeds memory budget")?;
                if calls.contains(&(line, col)) {
                    layer.calls.push((from.clone(), to.clone()));
                }
                layer
                    .references
                    .get_or_insert_default()
                    .push((from, to.clone(), test));
            }
        }
    }
    Ok(())
}
