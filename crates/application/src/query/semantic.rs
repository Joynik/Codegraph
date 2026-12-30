//! A bounded, disposable semantic layer per workspace language. Only exact local
//! coordinates cross the process boundary. Never persist opaque server objects.
#[cfg(all(feature = "swift-lsp", test))]
mod body;
mod checkpoint;
#[cfg(feature = "rust-native")]
pub(crate) mod native;
mod references;
pub(super) mod resources;
mod sites;
use codegraph::graph::MatchesTarget;
#[cfg(feature = "swift-lsp")]
pub(crate) use codegraph_swift_lsp::buffers::Buffers;
mod delta;
pub(crate) mod dynamic;
#[cfg(feature = "swift-lsp")]
mod swift;
use super::*;
use codegraph::graph::{Graph, Id};
pub(crate) use delta::Delta;
use std::hash::{Hash, Hasher};
#[cfg(feature = "swift-lsp")]
pub(crate) use swift::refresh_swift;

pub(crate) use codegraph_semantic_layer::Layer;
use codegraph_semantic_layer::Point;
use codegraph_semantic_layer::{LIMIT, decode};
// Dart stores value initializers and accessors as graph definitions. Only
// constructor tear-offs (Foo.new), not bare Type arguments, are callbacks.
pub(super) fn dart_callable(g: &Graph, id: Id, site: Option<&codegraph::graph::Call>) -> bool {
    let f = g.function(id);
    let at = (f.line, f.col);
    let relations = &g.files[id.0].relations;
    let start = relations.partition_point(|r| (r.line, r.column) < at);
    for r in relations[start..]
        .iter()
        .take_while(|r| (r.line, r.column) == at)
    {
        match r.kind.as_str() {
            "initializer" | "accessor" => return false,
            "class"
                if let Some(c) = site
                    && c.callback
                    && !c.lambda_body =>
            {
                return matches!(&c.receiver, codegraph_api::Receiver::Named(owner)
                    if owner.rsplit('.').next() == Some(c.name.as_str()));
            }
            _ => {}
        }
    }
    true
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
    let _ = index;
    let mut hash = xxhash_rust::xxh3::Xxh3::new();
    let config = Config::load(base, args.config.as_deref())?;
    let identity = config
        .identity(lang, root)
        .context("server identity unavailable")?;
    if lang == "dart" {
        "dart-callable-sites-v3".hash(&mut hash);
    }
    if crate::profiles::policy(lang).offline {
        "membership-v1".hash(&mut hash);
    }
    (crate::profiles::versions(lang), root, config, identity).hash(&mut hash);
    workspace::hash_environment(&mut hash);
    #[cfg(feature = "python-lsp")]
    if crate::profiles::policy(lang).environment {
        workspace::python_dependencies(root, &workspace::python_modules(index.graph()?))
            .hash(&mut hash);
    }
    workspace::dependency_stamp(root, lang).hash(&mut hash);
    Ok(hash.finish())
}
// Offline readers still validate the command, wrapper scripts, environment,
// dependencies and source generation. Prefer exact tool identity when present.
fn offline_profile(lang: &str, root: &Path, config: &Config) -> u64 {
    use std::os::unix::fs::MetadataExt;
    let mut hash = xxhash_rust::xxh3::Xxh3::new();
    (
        crate::profiles::versions(lang),
        "workspace-membership-v1",
        root,
        config.commands.get(lang),
        workspace::dependency_stamp(root, lang),
    )
        .hash(&mut hash);
    workspace::hash_environment(&mut hash);
    for arg in config.commands.get(lang).into_iter().flatten().skip(1) {
        if let Ok(m) = root.join(arg).metadata()
            && m.is_file()
        {
            (arg, m.dev(), m.ino(), m.len(), m.ctime(), m.ctime_nsec()).hash(&mut hash);
        }
    }
    hash.finish()
}
pub(crate) trait Compatible {
    fn compatible(&self, base: &Path, root: &Path, lang: &str, args: &Args, index: &Index) -> bool;
}
impl Compatible for Layer {
    fn compatible(&self, base: &Path, root: &Path, lang: &str, args: &Args, index: &Index) -> bool {
        match settings(base, root, lang, args, index) {
            Ok(profile) => profile == self.settings,
            Err(_)
                if crate::profiles::policy(lang).offline
                    && args.policy(lang) == analysis::Policy::Indexed =>
            {
                Config::load(base, args.config.as_deref()).is_ok_and(|config| {
                    config.identity(lang, root).is_none()
                        && self.offline == Some(offline_profile(lang, root, &config))
                })
            }
            Err(_) => false,
        }
    }
}
fn read(file: &Path) -> Result<Layer> {
    decode(file)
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
    if !roots.iter().any(|(_, lang)| args.live(lang)) {
        return true;
    }
    let index = match Index::require(base) {
        Ok(index) => index,
        Err(e) => {
            eprintln!("semantic snapshot unavailable: {e:#}");
            return false;
        }
    };
    // Initialize the shared graph before workers race to deserialize it.
    if roots
        .iter()
        .filter(|(_, lang)| args.live(lang))
        .nth(1)
        .is_some()
        && let Err(e) = index.graph()
    {
        eprintln!("semantic graph unavailable: {e:#}");
        return false;
    }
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
        build(
            base,
            root,
            lang,
            args,
            None,
            &index,
            inputs(base, root, lang, args, &index)?,
        )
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
    Refresh::default().warm(project, stamp, args).map(|_| ())
}

pub(crate) type Inputs = (u64, u64);

pub(crate) fn inputs(
    base: &Path,
    root: &Path,
    lang: &str,
    args: &Args,
    index: &Index,
) -> Result<Inputs> {
    Ok((
        index.semantic_key(lang),
        settings(base, root, lang, args, index)?,
    ))
}

// Share one immutable snapshot across workspaces for this pass only.
#[derive(Default)]
pub(crate) struct Refresh(std::sync::OnceLock<Result<Index>>);

impl Refresh {
    pub(crate) fn index(&self, base: &Path) -> Result<&Index> {
        self.0
            .get_or_init(|| Index::require(base))
            .as_ref()
            .map_err(|e| anyhow::anyhow!("{e:#}"))
    }

    pub(crate) fn warm(
        &self,
        project: &mut Project,
        stamp: &workspace::Stamp,
        args: &Args,
    ) -> Result<Option<Inputs>> {
        if args.saved(&project.lang)
            && crate::analysis::LANGUAGES.contains(&project.lang.as_str())
            && let Some(base) = args.root.as_deref()
        {
            let index = self.index(base)?;
            let keys = inputs(base, &project.root, &project.lang, args, index)?;
            build(
                base,
                &project.root.clone(),
                &project.lang.clone(),
                args,
                Some((project, stamp)),
                index,
                keys,
            )?;
            #[cfg(feature = "swift-lsp")]
            if crate::profiles::policy(&project.lang).rebase {
                project.swift_buffers = Buffers::capture(&project.root, stamp.files.keys());
            }
            return Ok(Some(keys));
        }
        Ok(None)
    }
}

fn build(
    base: &Path,
    root: &Path,
    lang: &str,
    args: &Args,
    existing: Option<(&mut Project, &workspace::Stamp)>,
    index: &Index,
    (key, config): Inputs,
) -> Result<()> {
    let started = std::time::Instant::now();
    let file = path(base, root, lang)?;
    let previous = read(&file).ok().filter(|l| l.settings == config);
    if previous.as_ref().is_some_and(|l| l.key == key) {
        return Ok(());
    }
    #[cfg(feature = "swift-lsp")]
    if crate::profiles::policy(lang).rebase
        && let Some(old) = &previous
        && swift::reuse_swift(base, root, args, index, old, key, &file)?
    {
        return Ok(());
    }
    let g = index.graph()?;
    #[cfg(feature = "swift-lsp")]
    let generated = crate::profiles::policy(lang).rebase && crate::swift::generated(root)?;
    #[cfg(feature = "swift-lsp")]
    let layout = generated
        .then(|| crate::swift::Layout::read(root))
        .transpose()?;
    let members = workspace::Membership::load(root, lang);
    let local_files: HashSet<_> = g
        .files
        .iter()
        .filter(|m| {
            language(&m.path) == Some(lang) && members.owns(root, &base.join(&m.path), lang)
        })
        .map(|m| m.path.as_path())
        .collect();
    let local = |id: Id| {
        let path = &g.files[id.0].path;
        local_files.contains(path.as_path())
            && base.join(path).strip_prefix(root).is_ok_and(|file| {
                #[cfg(feature = "swift-lsp")]
                {
                    layout.as_ref().is_none_or(|l| l.includes(file))
                }
                #[cfg(not(feature = "swift-lsp"))]
                {
                    let _ = file;
                    true
                }
            })
    };
    if !g.definitions().any(|(id, _)| local(id)) && !codegraph::graph::resources::supports(lang) {
        return publish(
            base,
            &file,
            Layer {
                key,
                settings: config,
                ..Default::default()
            },
            || {
                ensure!(
                    Index::current(base)?.semantic_key(lang) == key,
                    "obsolete empty snapshot"
                );
                Ok(())
            },
        );
    }
    let _exclusive;
    let mut owned;
    let mut config = config;
    let startup = crate::profiles::policy(lang)
        .startup_file
        .map(|name| root.join(name));
    let initial_lock = startup.as_ref().map(|path| path.try_exists()).transpose()? == Some(false);
    let p = if let Some((p, stamp)) = existing {
        let mut current = workspace::stamp(root, &[], lang)?;
        // A new rust-analyzer can create the first lockfile while initializing.
        // Never excuse changes to an existing lockfile or any open document.
        if let Some(lock) = startup.as_ref()
            && p.opened.is_empty()
            && !stamp.files.contains_key(lock)
        {
            current.files.remove(lock);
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
        if crate::profiles::policy(lang).shared_owner {
            let mut request = args.clone();
            request.root = Some(base.to_owned());
            match session::server_owner(root, lang, &cmd, &request)? {
                session::ServerAccess::Exclusive(owner, dir) => _exclusive = (owner, dir),
                session::ServerAccess::Served(_) => return Ok(()),
            }
        }
        owned = Project::start(root, lang, &cmd, args, None)?;
        // Cargo metadata can create the first lockfile before quiescence.
        if initial_lock && startup.is_some_and(|path| path.is_file()) {
            ensure!(
                Config::load(base, args.config.as_deref())?.command(lang, root)? == cmd,
                "server changed during startup"
            );
            config = settings(base, root, lang, args, index)?;
        }
        &mut owned
    };
    p.excluded = codegraph::Exclusions::load(base)?;
    #[cfg(feature = "swift-lsp")]
    if crate::profiles::policy(lang).rebase && !generated {
        crate::profiles::policy(lang).sync(&mut |method, params| p.server.call(method, params))?;
    }
    let caps = &p.server.caps["definitionProvider"];
    let links = &p.server.caps["documentLinkProvider"];
    ensure!(
        caps == true
            || caps.is_object()
            || codegraph::graph::resources::supports(lang) && (links == true || links.is_object()),
        "no definition provider"
    );
    let ready = std::time::Instant::now();
    p.server.reset_deadline(args.index_timeout.clamp(1, 86400));
    p.server.request_limit = Some(std::time::Duration::from_secs(args.rpc_timeout));
    let mut layer = Layer {
        key,
        #[cfg(feature = "swift-lsp")]
        layout: if crate::profiles::policy(lang).rebase {
            swift::capture(index)
        } else {
            None
        },
        settings: config,
        ..Default::default()
    };
    if codegraph::graph::resources::supports(lang) {
        resources::collect(p, base, g, &mut layer)?;
    }
    if let Some(kinds) = crate::analysis::occurrence_kinds(lang, local_files.len()) {
        let mut pending = checkpoint::Checkpoint::new_with_kind(base, root, lang, "occurrences")?;
        drop(previous);
        sites::collect(p, base, g, &local_files, &mut layer, &mut pending, kinds)?;
    } else {
        references::collect(p, base, index, &mut layer, previous, local, &local_files)?;
    }
    ensure!(
        !p.server.indexing()
            && Index::current(base)?.semantic_key(lang) == key
            && settings(base, root, lang, args, index)? == config
            && p.command_id.is_some()
            && p.command_id == Config::load(base, args.config.as_deref())?.identity(lang, root),
        "changed during semantic indexing"
    );
    if crate::profiles::policy(lang).offline {
        ensure!(
            crate::settings::options(base, args.config.as_deref())?.policies == args.policies,
            "Rust analysis policy changed during enrichment"
        );
        layer.offline = Some(offline_profile(
            lang,
            root,
            &Config::load(base, args.config.as_deref())?,
        ));
    }
    if args.timings {
        eprintln!(
            "semantic {lang} files={} definitions={} calls={} startup_ms={} analysis_ms={}",
            local_files.len(),
            layer.definitions.len(),
            layer.calls.len(),
            ready.duration_since(started).as_millis(),
            ready.elapsed().as_millis()
        );
    }
    publish(base, &file, layer, || {
        if crate::profiles::policy(lang).offline {
            ensure!(
                Index::current(base)?.semantic_key(lang) == key
                    && settings(base, root, lang, args, index)? == config
                    && crate::settings::options(base, args.config.as_deref())?.policies
                        == args.policies,
                "obsolete Rust snapshot"
            );
        }
        Ok(())
    })?;
    for kind in ["pending", "occurrences"] {
        let _ = fs::remove_file(layer_path(base, root, lang, kind)?);
    }
    if index.skipped().is_empty() {
        p.semantic_delta = Some(Delta::published(key, index.semantic_scope(lang)));
    }
    Ok(())
}

fn publish(
    base: &Path,
    file: &Path,
    mut layer: Layer,
    validate: impl FnOnce() -> Result<()>,
) -> Result<()> {
    let bytes = match codegraph_semantic_layer::encode(&layer) {
        Err(e)
            if e.downcast_ref::<serde_json::Error>()
                .is_some_and(|e| e.is_io())
                && layer.layout.take().is_some() =>
        {
            codegraph_semantic_layer::encode(&layer)?
        }
        result => result?,
    };
    codegraph_semantic_layer::publish(
        &Index::cache_dir(base)?,
        file,
        &bytes,
        layer.offline.is_some(),
        validate,
    )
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
    if !args.saved(lang)
        || codegraph_languages::provider(lang).is_some_and(|p| p.native)
            && args.rust_native.is_some()
    {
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
    overlay(index, lang, &layer, false)?;
    Some(layer)
}
fn overlay(index: &mut Index, lang: &str, layer: &Layer, direct_only: bool) -> Option<()> {
    codegraph_semantic_layer::overlay(index.graph_mut().ok()?, &layer.calls, direct_only, |path| {
        language(path) == Some(lang)
    });
    Some(())
}
pub(crate) trait LayerQuery {
    fn resolve(&self, g: &Graph, base: &Path, target: &str) -> Option<Point>;
    fn applicable(&self, index: &Index, base: &Path, target: &str, args: &Args) -> bool;
    fn covers(&self, index: &Index, base: &Path, target: &str) -> bool;
    fn answer(
        &self,
        i: &Index,
        base: &Path,
        ws: &workspace::Workspace,
        target: &str,
        args: &Args,
    ) -> Result<Report>;
}
impl LayerQuery for Layer {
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
    fn applicable(&self, index: &Index, base: &Path, target: &str, args: &Args) -> bool {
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
    fn covers(&self, index: &Index, base: &Path, target: &str) -> bool {
        index
            .graph()
            .ok()
            .is_some_and(|g| self.resolve(g, base, target).is_some())
    }
    fn answer(
        &self,
        i: &Index,
        base: &Path,
        ws: &workspace::Workspace,
        target: &str,
        args: &Args,
    ) -> Result<Report> {
        let mut out = Report::default();
        let g = i.graph()?;
        let contract = codegraph::graph::contract(g, &ws.1, target).map(|(p, l, c)| Point(p, l, c));
        let body = self.resolve(g, base, target);
        if codegraph::graph::resources::query_language(&ws.1)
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
                if codegraph::bridges::backend(&ws.1) {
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
                } else if crate::profiles::policy(ws.1.as_str()).call_sites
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
        if crate::profiles::policy(&ws.1).rebase && args.mode != Mode::Def {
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
        codegraph::graph::resources::query_language(&ws.1)
            .then(|| resources::lookup(graph, base, target, args))
            .flatten()
    };
    if args.mode == Mode::Def
        && let Some(report) = resource()
    {
        return Ok(Some(report));
    }
    let mut found = std::collections::BTreeSet::new();
    let pos = position(target);
    for (id, f) in graph.definitions() {
        let m = &graph.files[id.0];
        if m.incomplete
            || language(&m.path) != Some(ws.1.as_str())
            || !base.join(&m.path).starts_with(&ws.0)
        {
            continue;
        }
        if let Some((path, line, col)) = pos {
            if base.join(path) != base.join(&m.path) {
                continue;
            }
            if (line, col) == (f.line, f.col) {
                found.insert(id);
            } else {
                found.extend(
                    f.calls
                        .iter()
                        .filter(|c| (c.line, c.col) == (line, col))
                        .filter_map(|c| c.to),
                );
            }
        } else if f.matches_target(&m.path, target) {
            found.insert(id);
        }
    }
    if found.len() > 1 {
        if pos.is_none() {
            return Ok(None);
        }
        let mut out = Report::default();
        out.errors.push(format!(
            "{target}: ambiguous call, specify a definition location"
        ));
        let choices = found
            .iter()
            .take(args.max_results as usize)
            .map(|&id| {
                format!(
                    "{} {}",
                    graph.function(id).label(),
                    Point::of(graph, id).site()
                )
            })
            .collect();
        out.omitted = found.len().saturating_sub(args.max_results as usize);
        out.suggestions.insert(target.to_owned(), choices);
        return Ok(Some(out));
    }
    let Some(id) = found.pop_first() else {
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
    let mut omitted = 0;
    if args.mode == Mode::Refs {
        let mut references = graph.incoming(id).chain(
            graph
                .callbacks_to(id)
                .filter(|_| crate::profiles::policy(ws.1.as_str()).call_sites),
        );
        layer.references = Some(
            references
                .by_ref()
                .take(args.max_results as usize)
                .map(|(from, c)| {
                    (
                        Point(graph.files[from.0].path.clone(), c.line, c.col),
                        def.clone(),
                        graph.function(from).test,
                    )
                })
                .collect(),
        );
        omitted = references.count();
    }
    let mut out = layer.answer(index, base, ws, target, args)?;
    out.omitted += omitted;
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
    let mut reasons = Vec::new();
    if args.why && snapshot.is_err() {
        if state == "missing" {
            reasons.push(json!({"reason":"no snapshot for this configuration","action":"Run codegraph index with the same configuration"}));
        } else if let Ok(changes) = Index::changed_inputs(base) {
            for (path, reason) in changes {
                if let Some(lang) = language(&path)
                    && args.lang.as_deref().is_some_and(|l| l != lang)
                {
                    continue;
                }
                reasons.push(json!({"file":path,"language":language(&path),"reason":reason,"action":"Run codegraph index"}));
            }
        } else {
            reasons.push(json!({"reason":"unreadable or incompatible snapshot","action":"Run codegraph index to rebuild"}));
        }
    }
    if let Ok(i) = snapshot {
        result["skipped"] = json!(i.skipped().len());
        result["coverage"] = json!(if i.skipped().is_empty() {
            "complete"
        } else {
            "partial"
        });
        result["examples"] = json!(i.skipped().iter().take(5).collect::<Vec<_>>());
        let g = i.graph()?;
        if args.why {
            for path in i
                .skipped()
                .iter()
                .filter(|p| args.lang.as_deref().is_none_or(|l| language(p) == Some(l)))
            {
                let full = base.join(path);
                let bytes = full.symlink_metadata().ok().map(|m| m.len());
                let mut reason = json!({"file":path,"language":language(path),"bytes":bytes});
                let (why, action) = if i.deferred(path) {
                    reason["limit"] = json!(codegraph::source::budget());
                    (
                        "index input budget exceeded",
                        "Reduce inputs or raise CODEGRAPH_INDEX_INPUT_MIB and run codegraph index",
                    )
                } else if bytes.is_some_and(|v| v > codegraph::source::limit()) {
                    reason["limit"] = json!(codegraph::source::limit());
                    (
                        "file too large",
                        "Exclude the file or raise CODEGRAPH_MAX_FILE_MIB and run codegraph index",
                    )
                } else if codegraph::source::read(base, &full).is_err() {
                    (
                        "unreadable, binary or unsupported encoding",
                        "Check permissions and encoding, then run codegraph index",
                    )
                } else {
                    (
                        "parser did not produce a module",
                        "Check syntax and parser limits, then run codegraph index",
                    )
                };
                reason["reason"] = json!(why);
                reason["action"] = json!(action);
                reasons.push(reason);
            }
        }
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
            let skipped = i
                .skipped()
                .iter()
                .filter(|p| language(p) == Some(lang))
                .count();
            if args.policy(lang) == analysis::Policy::Native && codegraph::native::enabled(base) {
                let mut partial = 0usize;
                let mut sites = 0usize;
                let mut resolved = 0usize;
                let mut complete = 0usize;
                for m in g.files.iter().filter(|m| language(&m.path) == Some(lang)) {
                    if m.links_incomplete {
                        if args.why {
                            reasons.push(json!({"file":m.path,"language":lang,"reason":"partial Native links","action":"Run codegraph doctor --check and codegraph index"}));
                        }
                        partial += 1;
                    } else {
                        complete += 1;
                    }
                    // The same conditional call can have several destinations.
                    // Count its location once, regardless of target ordering.
                    let mut counted = std::collections::HashSet::new();
                    for c in m
                        .functions
                        .iter()
                        .flat_map(|f| &f.calls)
                        .filter(|c| !c.callback)
                    {
                        let position = (c.line, c.col);
                        if m.conditional_sites.contains(&position) && !counted.insert(position) {
                            continue;
                        }
                        sites += 1;
                        resolved += usize::from(c.to.is_some());
                    }
                }
                result["languages"][lang] = json!({"files":files,"skipped":skipped,"state":if partial==0 && skipped==0{"current"}else{"partial"},"backend":"native","partial_files":partial,
                  "complete_files":complete,"call_sites":sites,"resolved_calls":resolved,"unresolved_calls":sites-resolved});
                continue;
            }
            let mut rows = Vec::new();
            for (root, _) in workspaces.iter().filter(|(_, l)| l == lang) {
                let file = path(base, root, lang)?;
                let mut row = json!({"files":files,"state":"missing"});
                if !args.saved(lang)
                    || codegraph_languages::provider(lang).is_some_and(|p| p.native)
                        && args.rust_native.is_some()
                {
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
                                if let Some(stats) = layer.occurrences {
                                    row["occurrences"] = json!(stats);
                                }
                            } else {
                                row["state"] = json!("stale");
                            }
                        }
                    }
                }
                if args.saved(lang) && row["state"] != "current" {
                    for kind in ["occurrences", "pending"] {
                        let file = layer_path(base, root, lang, kind)?;
                        if let Ok((partial, cursor, _)) =
                            decode::<(Layer, usize, checkpoint::References)>(&file)
                            && partial.key == i.semantic_key(lang)
                            && partial.compatible(base, root, lang, args, &i)
                        {
                            row["state"] = json!("partial");
                            row["completed_definitions"] = json!(
                                partial
                                    .occurrences
                                    .map_or(partial.definitions.len(), |stats| stats.declarations)
                            );
                            row["processed_sites"] = json!(cursor);
                            break;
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
                if args.why && !matches!(row["state"].as_str(), Some("current" | "disabled")) {
                    reasons.push(json!({"file":root.strip_prefix(base).unwrap_or(root),"language":lang,"reason":format!("semantic layer {}",row["state"].as_str().unwrap_or("unavailable")),"action":"Check server settings and run codegraph index"}));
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
                    "completed_definitions",
                    "processed_sites",
                    "dynamic_calls",
                    "dynamic_reference_targets",
                ] {
                    if rows.iter().any(|r| r[field].is_number()) {
                        row[field] =
                            json!(rows.iter().filter_map(|r| r[field].as_u64()).sum::<u64>());
                    }
                }
                let mut scopes: HashMap<PathBuf, usize> = HashMap::new();
                let mut discovery = workspace::Discovery::default();
                for path in i.sources().filter(|f| language(f) == Some(lang)) {
                    let path = base.join(path);
                    let owner = discovery.owner(base, &path, lang, &roots);
                    *scopes.entry(owner).or_default() += 1;
                }
                for r in &mut rows {
                    let path = Path::new(r["root"].as_str().unwrap_or_default());
                    r["files"] = json!(scopes.get(path).copied().unwrap_or_default());
                }
                row["workspaces"] = json!(rows);
            }
            row["skipped"] = json!(skipped);
            result["languages"][lang] = row;
        }
    }
    if args.why {
        let omitted = reasons.len().saturating_sub(args.max_results as usize);
        reasons.truncate(args.max_results as usize);
        result["reasons"] = json!(reasons);
        result["omitted_reasons"] = json!(omitted);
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
        if args.why {
            for r in result["reasons"].as_array().into_iter().flatten() {
                let mut size = String::new();
                if let Some(bytes) = r["bytes"].as_u64() {
                    size = format!(" ({bytes} bytes)");
                }
                if let Some(limit) = r["limit"].as_u64() {
                    size.push_str(&format!(" limit={limit} bytes"));
                }
                println!(
                    "{} {} {}{} — {}",
                    r["language"].as_str().unwrap_or("index"),
                    r["file"].as_str().unwrap_or("."),
                    r["reason"].as_str().unwrap_or_default(),
                    size,
                    r["action"].as_str().unwrap_or_default()
                );
            }
            if let Some(n) = result["omitted_reasons"].as_u64().filter(|v| *v > 0) {
                println!("+{n} reasons omitted");
            }
        }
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
    for (root, lang) in workspace::for_servers(base, args).ok()? {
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

    #[test]
    fn workspaces_share_a_snapshot_only_within_one_refresh() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path().canonicalize().unwrap();
        fs::write(root.join("app.py"), "x=1").unwrap();
        Index::refresh(&root).unwrap();
        let pass = Refresh::default();
        let first = pass.index(&root).unwrap().publication();
        fs::write(root.join("app.py"), "x=22").unwrap();
        Index::refresh(&root).unwrap();
        assert!(pass.index(&root).unwrap().publication() == first);
        assert!(Refresh::default().index(&root).unwrap().publication() != first);
    }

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
