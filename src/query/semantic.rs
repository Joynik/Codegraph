//! A bounded, disposable semantic layer per workspace language. Only exact local
//! coordinates cross the process boundary. Never persist opaque server objects.
use super::*;
use codegraph::graph::{Graph, Id};
use std::{
    hash::{Hash, Hasher},
    io::{Read, Write},
    os::unix::fs::OpenOptionsExt,
};

const LIMIT: u64 = 32 * 1024 * 1024;
#[derive(Serialize, Deserialize, Clone, Debug, Hash, PartialEq, Eq)]
struct Point(PathBuf, usize, usize);
impl Point {
    fn of(g: &Graph, id: Id) -> Self {
        let f = g.function(id);
        Self(g.files[id.0].path.clone(), f.line, f.col)
    }
}
#[derive(Default, Serialize, Deserialize)]
pub(crate) struct Layer {
    key: u64,
    settings: u64,
    definitions: Vec<Point>,
    references: Option<Vec<(Point, Point, bool)>>,
    calls: Vec<(Point, Point)>,
}
fn path(base: &Path, lang: &str) -> Result<PathBuf> {
    ensure!(
        matches!(lang, "rust" | "typescript"),
        "unsupported semantic language"
    );
    Ok(Index::cache_dir(base)?.join(format!("semantic-1-{lang}")))
}
fn settings(base: &Path, root: &Path, args: &Args) -> Result<u64> {
    let mut hash = xxhash_rust::xxh3::Xxh3::new();
    (root, Config::load(base, args.config.as_deref())?).hash(&mut hash);
    workspace::hash_environment(&mut hash);
    Ok(hash.finish())
}
fn read(file: &Path) -> Result<Layer> {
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
pub fn refresh(base: &Path, args: &Args) {
    if args.syntax_only || args.follow_session {
        return;
    }
    let Ok(roots) = workspace::for_start(base, args) else {
        return;
    };
    for result in parallel(&roots, |(root, lang)| {
        if !matches!(lang.as_str(), "rust" | "typescript")
            || !(workspace::marker(root, lang)
                || args.config.is_some()
                || base.join(".codegraph").exists())
        {
            return Ok(());
        }
        build(base, root, lang, args, None)
    }) {
        if let Err(e) = result {
            logging::error("semantic_index", &e);
            eprintln!("semantic index unavailable: {e:#}");
        }
    }
}
pub fn warm(project: &mut Project, args: &Args) {
    if !args.no_index
        && matches!(project.lang.as_str(), "rust" | "typescript")
        && let Some(base) = args.root.as_deref()
        && let Err(e) = build(
            base,
            &project.root.clone(),
            &project.lang.clone(),
            args,
            Some(project),
        )
    {
        logging::error("semantic_index", &e);
    }
}
fn build(
    base: &Path,
    root: &Path,
    lang: &str,
    args: &Args,
    existing: Option<&mut Project>,
) -> Result<()> {
    let index = Index::require(base)?;
    let key = index.semantic_key();
    let config = settings(base, root, args)?;
    let file = path(base, lang)?;
    if read(&file).is_ok_and(|l| l.key == key && l.settings == config) {
        return Ok(());
    }
    let g = index.graph()?;
    let local = |id: Id| {
        language(&g.files[id.0].path) == Some(lang)
            && base.join(&g.files[id.0].path).starts_with(root)
    };
    let names: HashSet<_> = g
        .definitions()
        .filter(|(id, _)| local(*id))
        .map(|(_, f)| f.name.as_str())
        .collect();
    if names.is_empty() {
        return Ok(());
    }
    let mut owned;
    let p = if let Some(p) = existing {
        p
    } else {
        let cmd = Config::load(base, args.config.as_deref())?.command(lang, root)?;
        owned = Project::start(root, lang, &cmd, args.timeout, None)?;
        &mut owned
    };
    let caps = &p.server.caps["definitionProvider"];
    ensure!(caps == true || caps.is_object(), "no definition provider");
    p.server.request_limit = Some(std::time::Duration::from_secs(args.rpc_timeout));
    let mut layer = Layer {
        key,
        settings: config,
        ..Default::default()
    };
    let mut defs = HashMap::new();
    let references = &p.server.caps["referencesProvider"];
    if references == true || references.is_object() {
        layer.references = Some(Vec::new());
    }
    let files: HashSet<_> = g.files.iter().map(|m| m.path.as_path()).collect();
    for (id, f) in g.definitions().filter(|(id, _)| local(*id)) {
        let uri = p.open(&base.join(&g.files[id.0].path))?;
        let line = p
            .source(&uri)?
            .lines()
            .nth(f.line - 1)
            .context("missing definition")?;
        let ch = utf16(line, f.col)?;
        let target = Point::of(g, id);
        layer.definitions.push(target.clone());
        if let Some(refs) = &mut layer.references {
            let loc = location(&uri, &json!({"line":f.line-1,"character":ch}));
            for (site, _, _, _) in p.references(loc)? {
                let test = site.starts_with("[test] ");
                let Some((file, line, col)) = position(site.trim_start_matches("[test] ")) else {
                    continue;
                };
                let path = root.join(file);
                let Ok(path) = path.strip_prefix(base) else {
                    continue;
                };
                if files.contains(path) {
                    let source = Point(path.to_owned(), line, col);
                    if source != target {
                        refs.push((source, target.clone(), test));
                    }
                }
            }
        }
        defs.insert((uri, f.line - 1, ch), target);
    }
    for (id, f) in g.definitions().filter(|(id, _)| local(*id)) {
        let path = &g.files[id.0].path;
        let uri = p.open(&base.join(path))?;
        for c in f
            .calls
            .iter()
            .filter(|c| !c.callback && names.contains(c.name.as_str()))
        {
            let line = p
                .source(&uri)?
                .lines()
                .nth(c.line - 1)
                .context("missing call")?;
            let pos = json!({"line":c.line-1,"character":utf16(line,c.col)?});
            let reply = p
                .server
                .call("textDocument/definition", location(&uri, &pos))?;
            let d = match reply.as_array().map(Vec::as_slice) {
                Some([one]) => one,
                Some(_) => continue,
                None => &reply,
            };
            let (u, pos) = if d["targetUri"].is_string() {
                (&d["targetUri"], &d["targetSelectionRange"]["start"])
            } else {
                (&d["uri"], &d["range"]["start"])
            };
            if let (Some(u), Some(row), Some(col)) =
                (u.as_str(), pos["line"].as_u64(), pos["character"].as_u64())
                && let Some(target) = defs.get(&(u.to_owned(), row as usize, col as usize))
            {
                layer
                    .calls
                    .push((Point(path.clone(), c.line, c.col), target.clone()));
            }
        }
    }
    ensure!(
        !p.server.indexing()
            && Index::current(base)?.semantic_key() == key
            && settings(base, root, args)? == config,
        "changed during semantic indexing"
    );
    let bytes = serde_json::to_vec(&layer)?;
    ensure!(
        bytes.len() + 8 <= LIMIT as usize,
        "semantic layer too large"
    );
    let mut tmp = tempfile::NamedTempFile::new_in(Index::cache_dir(base)?)?;
    tmp.write_all(&xxhash_rust::xxh3::xxh3_64(&bytes).to_le_bytes())?;
    tmp.write_all(&bytes)?;
    tmp.persist(file)?;
    Ok(())
}
