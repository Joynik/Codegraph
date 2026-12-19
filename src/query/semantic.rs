//! A bounded, disposable semantic layer per workspace language. Only exact local
//! coordinates cross the process boundary. Never persist opaque server objects.
mod body;
pub(super) mod resources;
pub(crate) use body::Buffers;
mod delta;
pub(crate) mod dynamic;
mod swift;
use super::*;
use codegraph::graph::{Graph, Id};
pub(crate) use delta::Delta;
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
    // A partial layer lists only declarations with a complete references response.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    partial: Option<Vec<Point>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    swift: Option<swift::Layout>,
    key: u64,
    settings: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    offline: Option<u64>,
    definitions: Vec<Point>,
    references: Option<Vec<(Point, Point, bool)>>,
    calls: Vec<(Point, Point)>,
}
pub(crate) fn path(base: &Path, root: &Path, lang: &str) -> Result<PathBuf> {
    layer_path(base, root, lang, "semantic")
}
fn layer_path(base: &Path, root: &Path, lang: &str, kind: &str) -> Result<PathBuf> {
    ensure!(
        analysis::LANGUAGES.contains(&lang),
        "unsupported semantic language"
    );
    let mut name = format!("{kind}-1-{lang}");
    if root != base {
        let key = xxhash_rust::xxh3::xxh3_64(root.as_os_str().as_encoded_bytes());
        name.push_str(&format!("-{key:016x}"));
    }
    Ok(Index::cache_dir(base)?.join(name))
}
fn settings(base: &Path, root: &Path, lang: &str, args: &Args, index: &Index) -> Result<u64> {
    let mut hash = xxhash_rust::xxh3::Xxh3::new();
    let config = Config::load(base, args.config.as_deref())?;
    let identity = config
        .identity(lang, root)
        .context("server identity unavailable")?;
    (root, config, identity).hash(&mut hash);
    workspace::hash_environment(&mut hash);
    if lang == "python" {
        workspace::python_dependencies(root, &workspace::python_modules(index.graph()?))
            .hash(&mut hash);
    }
    workspace::dependency_stamp(root, lang).hash(&mut hash);
    Ok(hash.finish())
}
// Offline readers still validate the command, wrapper scripts, environment,
// dependencies and source generation. Prefer exact tool identity when present.
fn offline_profile(root: &Path, config: &Config) -> u64 {
    use std::os::unix::fs::MetadataExt;
    let mut hash = xxhash_rust::xxh3::Xxh3::new();
    (
        "rust-analyzer",
        root,
        &config.rust,
        workspace::dependency_stamp(root, "rust"),
    )
        .hash(&mut hash);
    workspace::hash_environment(&mut hash);
    for arg in config.rust.iter().skip(1) {
        if let Ok(m) = root.join(arg).metadata()
            && m.is_file()
        {
            (arg, m.dev(), m.ino(), m.len(), m.ctime(), m.ctime_nsec()).hash(&mut hash);
        }
    }
    hash.finish()
}
impl Layer {
    fn compatible(&self, base: &Path, root: &Path, lang: &str, args: &Args, index: &Index) -> bool {
        match settings(base, root, lang, args, index) {
            Ok(profile) => profile == self.settings,
            Err(_) if lang == "rust" && args.policy(lang) == analysis::Policy::Indexed => {
                Config::load(base, args.config.as_deref()).is_ok_and(|config| {
                    config.identity(lang, root).is_none()
                        && self.offline == Some(offline_profile(root, &config))
                })
            }
            Err(_) => false,
        }
    }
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
pub fn refresh(base: &Path, args: &Args, groups: Result<Vec<workspace::Workspace>>) -> bool {
    let roots = match groups {
        Ok(grouped) => grouped,
        Err(e) => {
            logging::error("semantic_index", &e);
            eprintln!("semantic discovery failed: {e:#}");
            return false;
        }
    };
    let mut complete = true;
    for result in parallel(&roots, |(root, lang)| {
        if !args.live(lang)
            || !crate::analysis::LANGUAGES.contains(&lang.as_str())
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
            complete = false;
            eprintln!("semantic index unavailable: {e:#}");
        }
    }
    complete
}
pub fn warm(project: &mut Project, stamp: &workspace::Stamp, args: &Args) {
    if let Err(e) = try_warm(project, stamp, args) {
        logging::error("semantic_index", &e);
    }
}
pub fn try_warm(project: &mut Project, stamp: &workspace::Stamp, args: &Args) -> Result<()> {
    if args.saved(&project.lang)
        && crate::analysis::LANGUAGES.contains(&project.lang.as_str())
        && let Some(base) = args.root.as_deref()
    {
        build(
            base,
            &project.root.clone(),
            &project.lang.clone(),
            args,
            Some((project, stamp)),
        )?;
        if project.lang == "swift" {
            project.swift_buffers = Buffers::capture(&project.root, stamp);
        }
    }
    Ok(())
}
fn build(
    base: &Path,
    root: &Path,
    lang: &str,
    args: &Args,
    existing: Option<(&mut Project, &workspace::Stamp)>,
) -> Result<()> {
    let index = Index::require(base)?;
    let key = index.semantic_key(lang);
    let config = settings(base, root, lang, args, &index)?;
    let file = path(base, root, lang)?;
    let previous = read(&file).ok().filter(|l| l.settings == config);
    if previous.as_ref().is_some_and(|l| l.key == key) {
        return Ok(());
    }
    if lang == "swift"
        && let Some(old) = &previous
        && reuse_swift(base, root, args, &index, old, key, &file)?
    {
        return Ok(());
    }
    let g = index.graph()?;
    let generated = lang == "swift" && crate::swift::generated(root)?;
    let layout = generated
        .then(|| crate::swift::Layout::read(root))
        .transpose()?;
    let local_files: HashSet<_> = g
        .files
        .iter()
        .filter(|m| {
            language(&m.path) == Some(lang) && workspace::owns(root, &base.join(&m.path), lang)
        })
        .map(|m| m.path.as_path())
        .collect();
    let local = |id: Id| {
        let path = &g.files[id.0].path;
        local_files.contains(path.as_path())
            && base
                .join(path)
                .strip_prefix(root)
                .is_ok_and(|file| layout.as_ref().is_none_or(|l| l.includes(file)))
    };
    let names: HashSet<_> = g
        .definitions()
        .filter(|(id, _)| local(*id))
        .map(|(_, f)| f.name.as_str())
        .collect();
    if names.is_empty() && !codegraph::graph::resources::supports(lang) {
        return Ok(());
    }
    let _exclusive;
    let mut owned;
    let mut config = config;
    let initial_lock = lang == "rust" && !root.join("Cargo.lock").try_exists()?;
    let p = if let Some((p, stamp)) = existing {
        let mut current = workspace::stamp(root, &[], lang)?;
        // A new rust-analyzer can create the first lockfile while initializing.
        // Never excuse changes to an existing lockfile or any open document.
        let lock = root.join("Cargo.lock");
        if lang == "rust" && p.opened.is_empty() && !stamp.files.contains_key(&lock) {
            current.files.remove(&lock);
        }
        ensure!(
            current == *stamp,
            "workspace changed before semantic indexing"
        );
        ensure!(
            p.command_id.is_some()
                && p.command_id == Config::load(base, args.config.as_deref())?.identity(lang, root),
            "server changed before semantic indexing"
        );
        p
    } else {
        let cmd = Config::load(base, args.config.as_deref())?.command(lang, root)?;
        if lang == "rust" {
            let mut request = args.clone();
            request.root = Some(base.to_owned());
            match session::rust_owner(root, &cmd, &request)? {
                session::RustAccess::Exclusive(owner, dir) => _exclusive = (owner, dir),
                session::RustAccess::Served(_) => return Ok(()),
            }
        }
        owned = Project::start(root, lang, &cmd, args, None)?;
        // Cargo metadata can create the first lockfile before quiescence.
        if initial_lock && root.join("Cargo.lock").is_file() {
            ensure!(
                Config::load(base, args.config.as_deref())?.command(lang, root)? == cmd,
                "server changed during startup"
            );
            config = settings(base, root, lang, args, &index)?;
        }
        &mut owned
    };
    p.excluded = codegraph::Exclusions::load(base)?;
    if lang == "swift" && !generated {
        p.server.sync_swift_index()?;
    }
    let caps = &p.server.caps["definitionProvider"];
    let links = &p.server.caps["documentLinkProvider"];
    ensure!(
        caps == true
            || caps.is_object()
            || codegraph::graph::resources::supports(lang) && (links == true || links.is_object()),
        "no definition provider"
    );
    p.server.request_limit = Some(std::time::Duration::from_secs(args.rpc_timeout));
    let mut layer = Layer {
        key,
        swift: if lang == "swift" {
            swift::Layout::capture(&index)
        } else {
            None
        },
        settings: config,
        ..Default::default()
    };
    if codegraph::graph::resources::supports(lang) {
        resources::collect(p, base, g, &mut layer)?;
    }
    let mut budget = LIMIT as usize;
    let mut charge = |a: &Point, b: &Point| -> Result<()> {
        budget = budget
            .checked_sub(a.0.as_os_str().len() + b.0.as_os_str().len() + 64)
            .context("semantic layer exceeds memory budget")?;
        Ok(())
    };
    let mut defs = HashMap::new();
    let references = &p.server.caps["referencesProvider"];
    if !crate::analysis::CALL_SITE_SERVERS.contains(&lang)
        && (references == true || references.is_object())
    {
        layer.references.get_or_insert_default();
    }
    let mut swift_sites = if lang == "swift" && layer.references.is_some() {
        previous
            .as_ref()
            .zip(layer.swift.as_ref())
            .and_then(|(old, layout)| p.swift_buffers.reusable(base, g, old, layout))
    } else {
        None
    };
    let saved = if lang == "swift" {
        None
    } else {
        p.semantic_delta
            .take()
            .and_then(|d| d.reusable(base, &index, lang, previous.as_ref()?, p))
    };

    // References are expensive for protocol witnesses like SwiftUI body. Only
    // index possible call targets. Other symbols use live lookup.
    let called: HashSet<_> = g
        .definitions()
        .filter(|(id, _)| lang == "swift" && local(*id))
        .flat_map(|(_, f)| f.calls.iter().map(|c| c.name.as_str()))
        .collect();
    // Keep only one extra Swift document open. SourceKit schedules diagnostics
    // for every open file, including files already processed by this pass.
    let mut opened_here: Option<String> = None;
    for (id, f) in g.definitions().filter(|(id, _)| local(*id)) {
        if lang == "swift" {
            if !called.contains(f.name.as_str())
                || g.files[id.0]
                    .relations
                    .iter()
                    .any(|r| r.kind == "computed-property" && (r.line, r.column) == (f.line, f.col))
            {
                continue;
            }
            let target = Point::of(g, id);
            if let Some(sites) = swift_sites.as_mut().and_then(|m| m.remove(&target))
                && let Some(refs) = &mut layer.references
            {
                charge(&target, &target)?;
                layer.definitions.push(target.clone());
                for (site, test) in sites {
                    charge(&site, &target)?;
                    refs.push((site, target.clone(), test));
                }
                continue;
            }
            let next = uri_of(&base.join(&g.files[id.0].path))?;
            if opened_here.as_ref().is_some_and(|uri| *uri != next)
                && let Some(uri) = opened_here.take()
            {
                p.server
                    .notify("textDocument/didClose", json!({"textDocument":{"uri":uri}}))?;
                p.opened.remove(&uri);
            }
            if !p.opened.contains(&next) {
                opened_here = Some(next);
            }
        }
        let uri = p.open(&base.join(&g.files[id.0].path))?;
        let line = p.source_line(&uri, f.line - 1)?;
        let ch = utf16(line, f.col)?;
        let target = Point::of(g, id);
        charge(&target, &target)?;
        layer.definitions.push(target.clone());
        // A test title anchors its body in the graph but declares no TS symbol.
        // Calls inside the body still participate in the second pass.
        if lang == "typescript" && f.test && f.name.starts_with("test: ") {
            continue;
        }
        if let Some(refs) = &mut layer.references {
            if let Some(sites) = saved.as_ref().and_then(|m| m.get(&target)) {
                for (site, test) in sites {
                    charge(site, &target)?;
                    refs.push(((*site).clone(), target.clone(), *test));
                }
                defs.insert((uri, f.line - 1, ch), target);
                continue;
            }
            let loc = location(&uri, &json!({"line":f.line-1,"character":ch}));
            p.references(loc, |p, uri, pos| {
                let (site, _) = p.site(uri, pos)?;
                let test = site.starts_with("[test] ");
                let Some((file, line, col)) = position(site.trim_start_matches("[test] ")) else {
                    return Ok(());
                };
                let path = root.join(file);
                let Ok(path) = path.strip_prefix(base) else {
                    return Ok(());
                };
                if local_files.contains(path) {
                    let source = Point(path.to_owned(), line, col);
                    if source != target {
                        charge(&source, &target)?;
                        refs.push((source, target.clone(), test));
                    }
                }
                Ok(())
            })
            .with_context(|| format!("references for {}", f.label()))?;
        }
        defs.insert((uri, f.line - 1, ch), target);
    }
    if let Some(uri) = opened_here {
        p.server
            .notify("textDocument/didClose", json!({"textDocument":{"uri":uri}}))?;
        p.opened.remove(&uri);
    }
    // Reuse a saved target only if the current references still identify
    // that exact call site uniquely. Overloads and changed bindings need definition.
    let mut current = HashMap::new();
    for (site, target, _) in layer.references.iter().flatten() {
        current
            .entry(site)
            .and_modify(|v: &mut Option<&Point>| {
                if *v != Some(target) {
                    *v = None;
                }
            })
            .or_insert(Some(target));
    }
    let mut additional_refs = Vec::new();
    let reusable: HashMap<_, _> = previous
        .iter()
        .flat_map(|l| l.calls.iter())
        .filter(|(site, to)| current.get(site) == Some(&Some(to)))
        .map(|(s, t)| (s, t))
        .collect();
    for (id, f) in g.definitions().filter(|(id, _)| local(*id)) {
        let path = &g.files[id.0].path;
        let uri = if lang == "swift" && layer.references.is_some() {
            uri_of(&base.join(path))?
        } else {
            p.open(&base.join(path))?
        };
        for c in f.calls.iter().filter(|c| {
            names.contains(c.name.as_str())
                || matches!(lang, "python" | "rust" | "typescript") && c.to.is_some()
        }) {
            let site = Point(path.clone(), c.line, c.col);
            // Swift references describe the identifier of the resolved overload. Join only
            // unique references at parser-confirmed call sites, never arbitrary name uses.
            if lang == "swift" && layer.references.is_some() {
                if let Some(Some(to)) = current.get(&site) {
                    charge(&site, to)?;
                    layer.calls.push((site, (*to).clone()));
                }
                continue;
            }
            // Require both the current server reference and the syntax target.
            // Ambiguous references and conflicting targets need definition lookup.
            if lang == "typescript"
                && let Some(id) = c.to
                && let Some(Some(to)) = current.get(&site)
                && **to == Point::of(g, id)
            {
                charge(&site, to)?;
                layer.calls.push((site, (*to).clone()));
                continue;
            }
            if let Some(to) = reusable.get(&site) {
                charge(&site, to)?;
                layer.calls.push((site, (*to).clone()));
                continue;
            }
            let line = p.source_line(&uri, c.line - 1)?;
            let pos = json!({"line":c.line-1,"character":utf16(line,c.col)?});
            let reply = p
                .server
                .call("textDocument/definition", location(&uri, &pos))?;
            let d = match reply.as_array().map(Vec::as_slice) {
                Some([one]) => one,
                Some(_) => continue,
                None => &reply,
            };
            let (u, pos) = definition_site(d);
            if let (Some(u), Some(row), Some(col)) =
                (u.as_str(), pos["line"].as_u64(), pos["character"].as_u64())
                && let Some(target) = defs.get(&(u.to_owned(), row as usize, col as usize))
            {
                // Servers can omit calls through re-exported aliases from references.
                // Only supplement missing sites backed by a unique definition.
                if matches!(lang, "python" | "rust")
                    && layer.references.is_some()
                    && !current.contains_key(&site)
                {
                    charge(&site, target)?;
                    additional_refs.push((site.clone(), target.clone(), f.test));
                }
                charge(&site, target)?;
                layer.calls.push((site, target.clone()));
            }
        }
    }
    if let Some(refs) = &mut layer.references {
        refs.extend(additional_refs);
    }
    ensure!(
        !p.server.indexing()
            && Index::current(base)?.semantic_key(lang) == key
            && settings(base, root, lang, args, &index)? == config
            && p.command_id.is_some()
            && p.command_id == Config::load(base, args.config.as_deref())?.identity(lang, root),
        "changed during semantic indexing"
    );
    if lang == "rust" {
        ensure!(
            crate::settings::options(base, args.config.as_deref())?.policies == args.policies,
            "Rust analysis policy changed during enrichment"
        );
        layer.offline = Some(offline_profile(
            root,
            &Config::load(base, args.config.as_deref())?,
        ));
    }
    publish(base, &file, layer, || {
        if lang == "rust" {
            ensure!(
                Index::current(base)?.semantic_key(lang) == key
                    && settings(base, root, lang, args, &index)? == config
                    && crate::settings::options(base, args.config.as_deref())?.policies
                        == args.policies,
                "obsolete Rust snapshot"
            );
        }
        Ok(())
    })?;
    if index.skipped().is_empty() {
        p.semantic_delta = Some(Delta::published(key, index.semantic_scope(lang)));
    }
    Ok(())
}

// The monitor checks before starting a replacement server. A stale
// document cache must never be labelled as synchronized by this shortcut.
pub(crate) fn refresh_swift(base: &Path, root: &Path, args: &Args) -> Result<bool> {
    let index = Index::current(base)?;
    let file = path(base, root, "swift")?;
    let Ok(old) = read(&file) else {
        return Ok(false);
    };
    if old.settings != settings(base, root, "swift", args, &index)? {
        return Ok(false);
    }
    let key = index.semantic_key("swift");
    if old.key == key {
        return Ok(true);
    }
    reuse_swift(base, root, args, &index, &old, key, &file)
}

fn reuse_swift(
    base: &Path,
    root: &Path,
    args: &Args,
    index: &Index,
    old: &Layer,
    key: u64,
    file: &Path,
) -> Result<bool> {
    let Some(layer) = swift::Layout::capture(index).and_then(|layout| layout.rebase(old, key))
    else {
        return Ok(false);
    };
    ensure!(
        Index::current(base)?.semantic_key("swift") == key
            && settings(base, root, "swift", args, index)? == old.settings,
        "changed during Swift coordinate update"
    );
    publish(base, file, layer, || Ok(()))?;
    Ok(true)
}

fn publish(
    base: &Path,
    file: &Path,
    mut layer: Layer,
    validate: impl FnOnce() -> Result<()>,
) -> Result<()> {
    let mut bytes = serde_json::to_vec(&layer)?;
    if bytes.len() + 8 > LIMIT as usize && layer.swift.take().is_some() {
        bytes = serde_json::to_vec(&layer)?;
    }
    ensure!(
        bytes.len() + 8 <= LIMIT as usize,
        "semantic layer too large"
    );
    let mut tmp = tempfile::NamedTempFile::new_in(Index::cache_dir(base)?)?;
    tmp.write_all(&xxhash_rust::xxh3::xxh3_64(&bytes).to_le_bytes())?;
    tmp.write_all(&bytes)?;
    // Serialization can be slow. Revalidate under the same short publication
    // lock as the syntax writer, without holding it during LSP work.
    let _guard = if layer.offline.is_some() {
        let dir = fs::File::open(Index::cache_dir(base)?)?;
        dir.lock()?;
        Some(dir)
    } else {
        None
    };
    validate()?;
    tmp.persist(file)?;
    Ok(())
}
pub fn available(base: &Path, args: &Args) -> bool {
    !args.safe
        && !args.no_index
        && args.targets.iter().any(|target| {
            position(target).is_some_and(|(p, _, _)| {
                language(p).is_some_and(|lang| {
                    args.saved(lang)
                        && workspace::choose(base, target, args, None).is_ok_and(|(root, _)| {
                            path(base, &root, lang).is_ok_and(|p| p.exists())
                                || dynamic::path(base, &root, lang).is_ok_and(|p| p.exists())
                        })
                })
            })
        })
}
pub fn load(
    index: &mut Index,
    base: &Path,
    (root, lang): &workspace::Workspace,
    args: &Args,
) -> Option<Layer> {
    if !args.saved(lang) {
        return None;
    }
    let valid = |l: &Layer| {
        l.key == index.semantic_key(lang) && l.compatible(base, root, lang, args, index)
    };
    let full = read(&path(base, root, lang).ok()?).ok().filter(valid);
    let extra = if args.policy(lang) == analysis::Policy::Dynamic {
        read(&dynamic::path(base, root, lang).ok()?)
            .ok()
            .filter(valid)
    } else {
        None
    };
    let layer = match (full, extra) {
        (Some(mut all), Some(extra)) => {
            let mut additions: HashMap<_, _> = extra.calls.into_iter().collect();
            for (site, _) in &all.calls {
                additions.remove(site);
            }
            all.calls.extend(additions);
            let known: HashSet<_> = all.definitions.iter().collect();
            let added: Vec<_> = extra
                .definitions
                .into_iter()
                .filter(|def| !known.contains(def))
                .collect();
            if all.references.is_none() && args.mode == Mode::Refs {
                all.partial = extra.partial;
                all.references = extra.references;
            } else if let Some(refs) = &mut all.references {
                refs.extend(
                    extra
                        .references
                        .into_iter()
                        .flatten()
                        .filter(|(_, def, _)| !known.contains(def)),
                );
            }
            all.definitions.extend(added);
            all
        }
        (Some(all), None)
            if args.policy(lang) == analysis::Policy::Dynamic
                && args.mode == Mode::Refs
                && all.references.is_none() =>
        {
            return None;
        }
        (Some(all), _) => all,
        (None, extra) => extra?,
    };
    let graph = index.graph_mut().ok()?;
    let ids: HashMap<_, _> = graph
        .definitions()
        .filter(|(id, _)| language(&graph.files[id.0].path) == Some(lang))
        .map(|(id, _)| (Point::of(graph, id), id))
        .collect();
    let calls: HashMap<_, _> = layer
        .calls
        .iter()
        .filter_map(|(site, to)| Some((site, *ids.get(to)?)))
        .collect();
    graph.invalidate_reverse();
    for m in &mut graph.files {
        if language(&m.path) != Some(lang) {
            continue;
        }
        let mut site = Point(m.path.clone(), 0, 0);
        for f in &mut m.functions {
            for c in &mut f.calls {
                site.1 = c.line;
                site.2 = c.col;
                if let Some(id) = calls.get(&site) {
                    c.displaced = c.to.filter(|prior| prior != id).map(Box::new);
                    c.confirmed = true;
                    c.to = Some(*id)
                }
            }
        }
    }
    Some(layer)
}
impl Point {
    fn site(&self) -> String {
        format!("{}:{}:{}", self.0.display(), self.1, self.2)
    }
    fn line(&self, base: &Path) -> Result<String> {
        let text = codegraph::source::read(base, &base.join(&self.0))?;
        Ok(text
            .lines()
            .nth(self.1.checked_sub(1).context("invalid row")?)
            .context("missing row")?
            .to_owned())
    }
}
impl Layer {
    pub(crate) fn into_call_sites(self) -> impl Iterator<Item = (PathBuf, usize, usize)> {
        self.calls
            .into_iter()
            .map(|(Point(file, line, col), _)| (file, line, col))
    }

    fn resolve(&self, g: &Graph, base: &Path, target: &str) -> Option<Point> {
        let mut matches = HashSet::new();
        if let Some((p, row, ch)) = position(target) {
            let point = Point(base.join(p).strip_prefix(base).ok()?.to_owned(), row, ch);
            if self.definitions.contains(&point) {
                return Some(point);
            }
            for (site, to) in &self.calls {
                if site == &point {
                    matches.insert(to.clone());
                }
            }
            if matches.is_empty() {
                for (site, to, _) in self.references.iter().flatten() {
                    if site == &point {
                        matches.insert(to.clone());
                    }
                }
            }
        } else {
            for (id, _) in g
                .definitions()
                .filter(|(id, f)| f.matches_target(&g.files[id.0].path, target))
            {
                let point = Point::of(g, id);
                if self.definitions.contains(&point) {
                    matches.insert(point);
                }
            }
        }
        if matches.len() == 1 {
            matches.into_iter().next()
        } else {
            None
        }
    }
    pub fn applicable(&self, index: &Index, base: &Path, target: &str, args: &Args) -> bool {
        let Some(covered) = &self.partial else {
            return true;
        };
        if !matches!(args.mode, Mode::Refs | Mode::Def) {
            return false;
        }
        let Ok(graph) = index.graph() else {
            return false;
        };
        if position(target).is_none()
            && graph
                .definitions()
                .filter(|(id, f)| f.matches_target(&graph.files[id.0].path, target))
                .take(2)
                .count()
                != 1
        {
            return false;
        }
        let Some(def) = self.resolve(graph, base, target) else {
            return false;
        };
        match args.mode {
            Mode::Refs => covered.contains(&def),
            Mode::Def => position(target).is_some(),
            _ => false,
        }
    }
    pub fn covers(&self, index: &Index, base: &Path, target: &str) -> bool {
        index
            .graph()
            .ok()
            .is_some_and(|g| self.resolve(g, base, target).is_some())
    }
    pub fn answer(
        &self,
        i: &Index,
        base: &Path,
        ws: &workspace::Workspace,
        target: &str,
        args: &Args,
    ) -> Result<Report> {
        let mut out = Report::default();
        let g = i.graph()?;
        let mut traits = g.files.iter().flat_map(|m| {
            m.relations
                .iter()
                .filter(|r| r.kind == "trait-method" && r.symbol == target)
                .map(|r| Point(m.path.clone(), r.line, r.column))
        });
        let contract = traits
            .next()
            .filter(|_| traits.next().is_none() && ws.1 == "rust");
        let body = self.resolve(g, base, target);
        if (codegraph::graph::resources::supports(&ws.1) || ws.1 == "typescript")
            && (body.is_none() || args.mode == Mode::Refs)
            && let Some(report) = resources::lookup(g, base, target, args)
        {
            if body.is_none() {
                return Ok(report);
            }
            out.merge(report, Path::new(""));
        }
        let Some(def) = body.clone().or(contract.clone()) else {
            out.suggest(i, args, target);
            out.errors.push(format!(
                "{target}: no unique indexed function, use --no-index for live lookup"
            ));
            return Ok(out);
        };
        match args.mode {
            Mode::Def => out.add(
                args,
                target,
                "def",
                "",
                def.site(),
                def.line(base)?.trim().chars().take(140).collect(),
            ),
            Mode::Refs => {
                if ws.1 == "rust" {
                    let mut request = args.clone();
                    request.root = Some(base.to_owned());
                    out.incoming_ipc(
                        i,
                        &request,
                        target,
                        &json!(uri_of(&base.join(&def.0))?),
                        &json!({"line":def.1-1,"character":utf16(&def.line(base)?,def.2)?}),
                        None,
                    );
                }
                if let Some(refs) = &self.references {
                    let mut by_file = std::collections::BTreeMap::<_, Vec<_>>::new();
                    for (site, to, test) in refs {
                        if to != &def {
                            continue;
                        }
                        if out.rows.len() >= args.max_results as usize {
                            out.omitted += 1;
                            continue;
                        }
                        let prefix = if *test { "[test] " } else { "" };
                        by_file
                            .entry(&site.0)
                            .or_default()
                            .push((site.1, out.rows.len()));
                        out.add(
                            args,
                            target,
                            "ref",
                            "",
                            format!("{prefix}{}", site.site()),
                            String::new(),
                        );
                    }
                    // Read each file once without changing the server's reference order.
                    for (path, mut sites) in by_file {
                        sites.sort_unstable();
                        let text = match codegraph::source::read(base, &base.join(path)) {
                            Ok(text) => text,
                            Err(e) => {
                                logging::error("reference_source", &e);
                                out.errors.push(format!(
                                    "{target}: reference source unavailable: {}",
                                    path.display()
                                ));
                                continue;
                            }
                        };
                        let mut lines = text.lines().enumerate().peekable();
                        for (line, idx) in sites {
                            while lines.peek().is_some_and(|(n, _)| *n + 1 < line) {
                                lines.next();
                            }
                            let Some((_, text)) = lines.peek().filter(|(n, _)| *n + 1 == line)
                            else {
                                out.errors.push(format!(
                                    "{target}: stale reference: {}:{line}",
                                    path.display()
                                ));
                                break;
                            };
                            out.rows[idx].detail = text.trim().chars().take(140).collect();
                        }
                    }
                } else if crate::analysis::CALL_SITE_SERVERS.contains(&ws.1.as_str())
                    && let Some(report) = static_lookup(i, base, ws, target, args)?
                {
                    return Ok(report);
                } else {
                    out.errors
                        .push(format!("{target}: references unavailable, use --no-index"));
                }
            }
            _ => {
                if body.is_some() {
                    match graph::route(i, base, ws, &def.site(), args, None, false) {
                        Some(report) => out = report,
                        None => out.errors.push(format!(
                            "{target}: indexed traversal unavailable, refresh the index"
                        )),
                    }
                }
                for row in &mut out.rows {
                    row.target = target.into();
                }
                if let Some(n) = out.tests.remove(&def.site()) {
                    out.tests.insert(target.into(), n);
                }
            }
        }
        if contract.is_some() && args.mode == Mode::Impact && args.include_possible {
            for m in &g.files {
                for r in m
                    .relations
                    .iter()
                    .filter(|r| r.kind == "implements-method" && r.detail == target)
                {
                    out.add(
                        args,
                        target,
                        "impl?graph",
                        &r.symbol,
                        Point(m.path.clone(), r.line, r.column).site(),
                        format!("implements {target}"),
                    );
                }
            }
        }
        if body.is_none() && args.mode != Mode::Def {
            if args.mode == Mode::Impact {
                out.add(
                    args,
                    target,
                    "def",
                    "",
                    def.site(),
                    def.line(base)?.trim().into(),
                );
            }
            if args.mode != Mode::Impact || !args.include_possible {
                out.errors.push(format!(
                    "{target}: trait signature has no indexed body, use --no-index"
                ));
            }
        }
        if ws.1 == "swift" && args.mode != Mode::Def {
            out.errors.push(format!(
                "{target}: Swift index coverage unverified; results may be incomplete"
            ));
        }
        if out.rows.is_empty() && out.errors.is_empty() && out.tests.is_empty() {
            out.add(args, target, "none", "", String::new(), String::new());
        }
        Ok(out)
    }
}

// Build a bounded view for one function. No second workspace layer is stored.
pub fn static_lookup(
    index: &Index,
    base: &Path,
    ws: &workspace::Workspace,
    target: &str,
    args: &Args,
) -> Result<Option<Report>> {
    if args.mode != Mode::Def && !(args.mode == Mode::Refs && !args.live(&ws.1)) {
        return Ok(None);
    }
    let graph = index.graph()?;
    let resource = || {
        (codegraph::graph::resources::supports(&ws.1) || ws.1 == "typescript")
            .then(|| resources::lookup(graph, base, target, args))
            .flatten()
    };
    if args.mode == Mode::Def
        && let Some(report) = resource()
    {
        return Ok(Some(report));
    }
    let mut found = None;
    let pos = position(target);
    for (id, f) in graph.definitions() {
        let m = &graph.files[id.0];
        if m.incomplete
            || language(&m.path) != Some(ws.1.as_str())
            || !base.join(&m.path).starts_with(&ws.0)
        {
            continue;
        }
        let candidate = if let Some((path, line, col)) = pos {
            if base.join(path) != base.join(&m.path) {
                continue;
            }
            if (line, col) == (f.line, f.col) {
                Some(id)
            } else {
                f.calls
                    .iter()
                    .find(|c| (c.line, c.col) == (line, col))
                    .and_then(|c| c.to)
            }
        } else {
            f.matches_target(&m.path, target).then_some(id)
        };
        if let Some(candidate) = candidate {
            if found.is_some_and(|other| other != candidate) {
                return Ok(None);
            }
            found = Some(candidate);
        }
    }
    let Some(id) = found else {
        return Ok(resource());
    };
    let def = Point::of(graph, id);
    let mut layer = Layer {
        definitions: vec![def.clone()],
        ..Default::default()
    };
    if let Some((file, line, col)) = pos {
        let Some(path) = base.join(file).strip_prefix(base).ok().map(Path::to_owned) else {
            return Ok(None);
        };
        layer.calls.push((Point(path, line, col), def.clone()));
    }
    if args.mode == Mode::Refs {
        layer.references = Some(
            graph
                .incoming(id)
                .chain(
                    graph
                        .callbacks_to(id)
                        .filter(|_| crate::analysis::CALL_SITE_SERVERS.contains(&ws.1.as_str())),
                )
                .take(args.max_results as usize + 1)
                .map(|(from, c)| {
                    (
                        Point(graph.files[from.0].path.clone(), c.line, c.col),
                        def.clone(),
                        graph.function(from).test,
                    )
                })
                .collect(),
        );
    }
    let mut out = layer.answer(index, base, ws, target, args)?;
    if args.mode == Mode::Refs {
        out.rows.retain(|r| r.kind != "none");
        out.errors.push(format!(
            "{target}: static references cover resolved calls and IPC only"
        ));
    }
    Ok(Some(out))
}

pub fn summary(base: &Path, args: &Args) -> Result<Value> {
    let snapshot = Index::current(base);
    let state = if snapshot.is_ok() {
        "current"
    } else if Index::generation(base).is_ok() {
        "stale-or-invalid"
    } else {
        "missing"
    };
    let mut result = json!({"index":state,"languages":{}});
    if let Ok(i) = snapshot {
        result["skipped"] = json!(i.skipped().len());
        result["examples"] = json!(i.skipped().iter().take(5).collect::<Vec<_>>());
        let g = i.graph()?;
        let mut roots = args.clone();
        roots.root = Some(base.to_owned());
        let workspaces = workspace::grouped(base, &roots)?;
        for lang in crate::analysis::LANGUAGES {
            if args.lang.as_deref().is_some_and(|v| v != lang) {
                continue;
            }
            let files = i.sources().filter(|f| language(f) == Some(lang)).count();
            if files == 0 {
                continue;
            }
            let mut rows = Vec::new();
            for (root, _) in workspaces.iter().filter(|(_, l)| l == lang) {
                let file = path(base, root, lang)?;
                let mut row = json!({"files":files,"state":"missing"});
                if !args.saved(lang) {
                    row["state"] = json!("disabled");
                } else if file.try_exists()? {
                    match read(&file) {
                        Err(_) => row["state"] = json!("invalid"),
                        Ok(layer) => {
                            if layer.key == i.semantic_key(lang)
                                && layer.compatible(base, root, lang, args, &i)
                            {
                                let targets: HashMap<_, _> =
                                    layer.calls.iter().map(|(s, t)| (s, t)).collect();
                                let mut direct = 0;
                                let mut callbacks = 0;
                                let mut pairs = HashSet::new();
                                for (id, f) in g.definitions() {
                                    let m = &g.files[id.0];
                                    if language(&m.path) != Some(lang) {
                                        continue;
                                    }
                                    for c in &f.calls {
                                        if let Some(to) =
                                            targets.get(&Point(m.path.clone(), c.line, c.col))
                                        {
                                            if c.callback {
                                                callbacks += 1;
                                            } else {
                                                direct += 1;
                                                pairs.insert((id, *to));
                                            }
                                        }
                                    }
                                }
                                row = json!({"files":files,"state":"current","definitions":layer.definitions.len(),"references":layer.references.as_ref().map(Vec::len),"confirmed_calls":direct,"confirmed_pairs":pairs.len(),"confirmed_callbacks":callbacks});
                            } else {
                                row["state"] = json!("stale");
                            }
                        }
                    }
                }
                if args.policy(lang) == analysis::Policy::Dynamic
                    && args.saved(lang)
                    && let Ok(extra) = read(&dynamic::path(base, root, lang)?)
                    && extra.key == i.semantic_key(lang)
                    && extra.compatible(base, root, lang, args, &i)
                {
                    row["dynamic_calls"] = json!(extra.calls.len());
                    row["dynamic_reference_targets"] =
                        json!(extra.partial.as_ref().map_or(0, Vec::len));
                }
                row["root"] = json!(root);
                rows.push(row);
            }
            let mut row =
                json!({"files":files,"state":if args.saved(lang) {"missing"} else {"disabled"}});
            if rows.len() == 1 {
                row = rows.pop().unwrap();
                row.as_object_mut().unwrap().remove("root");
            } else if let Some(first) = rows.first() {
                row["state"] = if rows.iter().all(|r| r["state"] == first["state"]) {
                    first["state"].clone()
                } else {
                    json!("partial")
                };
                for field in [
                    "definitions",
                    "references",
                    "confirmed_calls",
                    "confirmed_pairs",
                    "confirmed_callbacks",
                    "dynamic_calls",
                    "dynamic_reference_targets",
                ] {
                    if rows.iter().any(|r| r[field].is_number()) {
                        row[field] =
                            json!(rows.iter().filter_map(|r| r[field].as_u64()).sum::<u64>());
                    }
                }
                for r in &mut rows {
                    r.as_object_mut().unwrap().remove("files");
                }
                row["workspaces"] = json!(rows);
            }
            result["languages"][lang] = row;
        }
    }
    Ok(result)
}
pub fn status(base: &Path, args: &Args) -> Result<bool> {
    let result = summary(base, args)?;
    let state = result["index"].as_str().unwrap_or("unknown");
    if args.json {
        println!("{result}");
    } else {
        println!(
            "index={state} skipped={}",
            result["skipped"].as_u64().unwrap_or_default()
        );
        for file in result["examples"].as_array().into_iter().flatten() {
            println!("skipped {file}");
        }
        if let Some(langs) = result["languages"].as_object() {
            for (lang, row) in langs {
                print!("{lang} {}", row["state"].as_str().unwrap_or("unknown"));
                for (k, v) in row
                    .as_object()
                    .into_iter()
                    .flatten()
                    .filter(|(k, _)| *k != "state")
                {
                    print!(" {k}={v}");
                }
                println!();
            }
        }
    }
    Ok(true)
}

// Check dependencies independently of syntax changes when native events are unavailable.
pub(crate) fn poll_key(base: &Path, args: &Args, index: &Index) -> Option<u64> {
    let mut hash = xxhash_rust::xxh3::Xxh3::new();
    for (root, lang) in workspace::grouped(base, args).ok()? {
        if !args.live(&lang) {
            continue;
        }
        (
            root.as_path(),
            &lang,
            settings(base, &root, &lang, args, index).ok(),
        )
            .hash(&mut hash);
    }
    Some(hash.finish())
}

#[cfg(test)]
mod saved_answers {
    use super::*;
    use clap::Parser;

    fn snapshot() -> (tempfile::TempDir, workspace::Workspace, Index, Layer) {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().canonicalize().unwrap();
        fs::write(base.join("app.py"), "def run(): pass\n").unwrap();
        Index::refresh(&base).unwrap();
        let i = Index::current(&base).unwrap();
        let g = i.graph().unwrap();
        let definitions = g.definitions().map(|(id, _)| Point::of(g, id)).collect();
        (
            dir,
            (base, "python".into()),
            i,
            Layer {
                definitions,
                ..Default::default()
            },
        )
    }

    #[test]
    fn missing_impact_source_is_not_an_empty_result() {
        let (_dir, ws, i, l) = snapshot();
        let callers = Args::parse_from(["cg", "callers", "run"]);
        let empty = l.answer(&i, &ws.0, &ws, "run", &callers).unwrap();
        assert!(empty.errors.is_empty());
        assert_eq!(empty.rows[0].kind, "none");
        fs::remove_file(ws.0.join("app.py")).unwrap();
        let impact = Args::parse_from(["cg", "impact", "run"]);
        let report = l.answer(&i, &ws.0, &ws, "run", &impact).unwrap();
        assert!(!report.errors.is_empty());
        assert!(report.rows.is_empty());
    }

    #[test]
    fn stale_reference_snippets_keep_sites_and_other_files() {
        let (_dir, ws, i, mut l) = snapshot();
        let def = l.definitions[0].clone();
        l.references = Some(vec![
            (Point("gone.py".into(), 1, 1), def.clone(), false),
            (Point("app.py".into(), 8, 1), def.clone(), false),
            (Point("app.py".into(), 1, 5), def, false),
        ]);
        let args = Args::parse_from(["cg", "refs", "run"]);
        let report = l.answer(&i, &ws.0, &ws, "run", &args).unwrap();
        assert_eq!(report.rows.len(), 3);
        assert_eq!(report.rows[0].site, "gone.py:1:1");
        assert_eq!(report.rows[1].site, "app.py:8:1");
        assert_eq!(report.rows[2].detail, "def run(): pass");
        assert_eq!(report.errors.len(), 2);
    }
}
