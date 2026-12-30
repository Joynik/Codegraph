//! Complete graph providers for the current indexing or query scope.
mod dart;
use super::*;
use codegraph_core::graph::{Call, Function, Module};
use codegraph_core::{GRAPH_PROTOCOL, NativeGraph, Receiver};
pub use dart::DartCache;
use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    sync::Arc,
};

type Analyze = dyn Fn(&Path, &[&Path]) -> Result<NativeGraph> + Send + Sync;
pub struct Provider {
    pub language: String,
    pub identity: u64,
    pub markers: &'static [&'static str],
    pub dependency_stamp: fn(&Path, &str) -> u64,
    pub dynamic: bool,
    pub analyze: Box<Analyze>,
}
#[derive(Debug)]
pub(crate) struct Failure;
impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Native provider failed")
    }
}
pub(crate) fn report(root: &Path, e: &anyhow::Error) {
    if let Some(p) = plan(root) {
        (p.on_error)(e)
    }
}
struct Plan {
    dart_cache: Option<DartCache>,
    on_error: fn(&anyhow::Error),
    root: PathBuf,
    providers: Vec<Provider>,
}
thread_local! {static CURRENT:RefCell<Option<Arc<Plan>>>=const{RefCell::new(None)};}
pub struct Scope(Option<Arc<Plan>>, std::marker::PhantomData<std::rc::Rc<()>>);
impl Drop for Scope {
    fn drop(&mut self) {
        CURRENT.with(|v| v.replace(self.0.take()));
    }
}
pub fn select(root: &Path, providers: Vec<Provider>, on_error: fn(&anyhow::Error)) -> Scope {
    select_cached(root, providers, on_error, None)
}
pub fn select_cached(
    root: &Path,
    providers: Vec<Provider>,
    on_error: fn(&anyhow::Error),
    dart_cache: Option<DartCache>,
) -> Scope {
    let plan = (!providers.is_empty()).then(|| {
        Arc::new(Plan {
            dart_cache,
            root: root.to_owned(),
            providers,
            on_error,
        })
    });
    Scope(CURRENT.with(|v| v.replace(plan)), std::marker::PhantomData)
}
fn plan(root: &Path) -> Option<Arc<Plan>> {
    CURRENT
        .with(|v| v.borrow().clone())
        .filter(|p| p.root == root)
}
/// Capture the effective provider set once, including any fallback to Syntax.
pub fn inherit() -> impl Fn() -> Scope + Send + Sync {
    let plan = CURRENT.with(|v| v.borrow().clone());
    move || {
        Scope(
            CURRENT.with(|v| v.replace(plan.clone())),
            std::marker::PhantomData,
        )
    }
}
pub fn active(lang: &str) -> bool {
    CURRENT.with(|v| {
        v.borrow()
            .as_ref()
            .is_some_and(|p| p.providers.iter().any(|v| v.language == lang))
    })
}
pub fn enabled(root: &Path) -> bool {
    plan(root).is_some()
}
pub fn dynamic(root: &Path) -> bool {
    plan(root).is_some_and(|p| p.providers.iter().any(|v| v.dynamic))
}
pub fn fallback() {
    CURRENT.with(|v| v.replace(None));
}
/// Fold nested dependency stamps into the manifest during the existing snapshot walk.
pub(crate) fn manifest_stamp(root: &Path, file: &Path, stamp: u64) -> u64 {
    let Some(plan) = plan(root) else { return stamp };
    let Some(dir) = file.parent() else {
        return stamp;
    };
    plan.providers
        .iter()
        .filter(|p| p.markers.iter().any(|name| file.ends_with(name)))
        .fold(stamp, |v, p| {
            dir.ancestors()
                .take_while(|a| a.starts_with(root) && *a != root)
                .fold(v, |h, a| {
                    h.rotate_left(7) ^ (p.dependency_stamp)(a, &p.language)
                })
        })
}
pub(crate) fn key(root: &Path) -> Option<u64> {
    use std::hash::{Hash, Hasher};
    let plan = plan(root)?;
    let mut h = xxhash_rust::xxh3::Xxh3::new();
    GRAPH_PROTOCOL.hash(&mut h);
    for p in &plan.providers {
        (&p.language, p.identity).hash(&mut h);
    }
    Some(h.finish())
}
/// Use the indexing validator without writing a snapshot or activating fallback.
pub fn probe(root: &Path, files: &[PathBuf]) -> Result<usize> {
    ensure!(enabled(root) && !files.is_empty(), "no active Native probe");
    let batch = Batch::run(root, files.iter())?;
    ensure!(
        batch.modules.len() == files.len(),
        "incomplete Native probe"
    );
    Ok(batch
        .modules
        .values()
        .filter(|m| m.links_incomplete)
        .count())
}
#[derive(Default)]
pub(crate) struct Batch {
    pub modules: BTreeMap<PathBuf, Module>,
    paths: Vec<PathBuf>,
    draft: Option<dart::Draft>,
}
impl Batch {
    pub fn run<'a>(root: &Path, files: impl Iterator<Item = &'a PathBuf>) -> Result<Self> {
        let mut out = Self::default();
        let Some(plan) = plan(root) else {
            return Ok(out);
        };
        let selected: BTreeSet<_> = files.collect();
        for provider in &plan.providers {
            let lang = &provider.language;
            let inputs: Vec<_> = selected
                .iter()
                .filter(|p| language(p) == Some(lang.as_str()))
                .map(|p| p.as_path())
                .collect();
            if inputs.is_empty() {
                continue;
            }
            let graph = (provider.analyze)(root, &inputs)?;
            ensure!(
                (graph.version == GRAPH_PROTOCOL
                    || (graph.version == 2
                        && graph.workspaces.iter().all(|w| w.external.is_empty())))
                    && graph.language == *lang,
                "incompatible Native graph"
            );
            let before = out.paths.len();
            // Register only requested peer files. References do not depend on workspace order.
            let mut peers: HashMap<_, HashMap<_, _>> = graph
                .workspaces
                .iter()
                .flat_map(|w| &w.external)
                .map(|(_, path, _, _)| (path.clone(), HashMap::new()))
                .collect();
            if !peers.is_empty() {
                let mut offset = before;
                let mut owners = HashSet::new();
                for ws in &graph.workspaces {
                    let mut counts = vec![0; ws.files.len()];
                    for path in &ws.files {
                        ensure!(owners.insert(path), "duplicate Native workspace owner");
                    }
                    for d in &ws.definitions {
                        let (i, line, col) = d.at;
                        let path = ws.files.get(i).context("unknown Native file")?;
                        if let Some(index) = peers.get_mut(path) {
                            index.insert((line, col), (offset + i, counts[i]));
                        }
                        counts[i] += 1;
                    }
                    offset += ws.files.len();
                }
            }
            let single = plan.providers.len() == 1 && graph.workspaces.len() == 1;
            for mut ws in graph.workspaces {
                // Fall back to the generic validator for peers, partial graphs,
                // larger inputs and providers with different workspace layouts.
                if let Some(cache) = &plan.dart_cache
                    && single
                    && lang == "dart"
                    && graph.version == GRAPH_PROTOCOL
                    && !ws.partial
                    && ws.partial_files.is_empty()
                    && ws.external.is_empty()
                    && ws.conditional.is_empty()
                    && ws.files == inputs
                    && ws.files.len() <= 4096
                    && ws.definitions.len() <= 32768
                    && ws.sites.len() <= 65536
                    && ws.callbacks.len() <= ws.sites.len()
                    && ws.deferred.len() <= ws.callbacks.len()
                {
                    out.draft = Some(dart::Draft::prepare(cache, &mut ws)?);
                }
                let mut defs = HashMap::new();
                let mut modules = Vec::new();
                let start = out.paths.len();
                let partial_files: HashSet<_> = ws.partial_files.into_iter().collect();
                ensure!(
                    partial_files.iter().all(|&i| i < ws.files.len()),
                    "unknown partial Native file"
                );
                for (id, path) in ws.files.into_iter().enumerate() {
                    ensure!(
                        path.is_relative()
                            && path
                                .components()
                                .all(|p| matches!(p, std::path::Component::Normal(_)))
                            && language(&path) == Some(lang.as_str()),
                        "invalid Native path"
                    );
                    out.paths.push(path.clone());
                    if let Some(m) = out.draft.as_ref().and_then(|d| d.reused(id)) {
                        for (n, f) in m.functions.iter().enumerate() {
                            defs.insert((id, f.line, f.col), (start + id, n));
                        }
                        modules.push(m.clone());
                        continue;
                    }
                    modules.push(Module {
                        path,
                        links_incomplete: ws.partial || partial_files.contains(&id),
                        ..Default::default()
                    });
                }
                for d in ws.definitions {
                    let (i, line, col) = d.at;
                    let m = modules.get_mut(i).context("unknown Native file")?;
                    ensure!(
                        line > 0
                            && col > 0
                            && d.end >= line
                            && !d.name.is_empty()
                            && defs.insert(d.at, (start + i, m.functions.len())).is_none(),
                        "invalid Native definition"
                    );
                    m.functions.push(Function {
                        name: d.name,
                        owner: d.owner,
                        line,
                        col,
                        end: d.end,
                        test: d.test || is_test_file(&m.path),
                        parent: None,
                        invokes_first: false,
                        flow: vec![],
                        calls: vec![],
                    });
                }
                let mut external = HashMap::new();
                for (site, path, line, col) in ws.external {
                    ensure!(
                        line > 0
                            && col > 0
                            && path
                                .components()
                                .all(|c| matches!(c, std::path::Component::Normal(_))),
                        "invalid Native peer"
                    );
                    let id = peers[&path].get(&(line, col)).copied();
                    ensure!(
                        id.is_none_or(|(i, _)| !(start..out.paths.len()).contains(&i)),
                        "local Native peer"
                    );
                    ensure!(external.insert(site, id).is_none(), "duplicate Native peer");
                }
                let mut seen = HashSet::new();
                let mut callbacks: HashSet<_> = ws.callbacks.into_iter().collect();
                let deferred: HashSet<_> = ws.deferred.into_iter().collect();
                ensure!(
                    deferred.is_subset(&callbacks),
                    "invalid deferred Native call"
                );
                let mut alternatives = HashMap::new();
                let mut conditional: HashSet<_> = ws.conditional.into_iter().collect();
                for (from, site, to) in ws.sites {
                    let (_, j) = *defs.get(&from).context("unknown Native caller")?;
                    let (i, line, col) = site;
                    ensure!(
                        i == from.0
                            && line >= from.1
                            && line <= modules[i].functions[j].end
                            && col > 0,
                        "invalid Native site"
                    );
                    // A provider may report multiple local targets for one conditional call.
                    // Ordinary sites, external peers and repeated targets stay unique.
                    if conditional.contains(&site) && to.is_some() {
                        let (caller, targets) = alternatives
                            .entry(site)
                            .or_insert_with(|| (from, HashSet::new()));
                        ensure!(
                            *caller == from
                                && targets.insert(to)
                                && (targets.len() > 1 || seen.insert(site)),
                            "invalid Native alternatives"
                        );
                    } else {
                        ensure!(seen.insert(site), "duplicate Native site");
                    }
                    let to = to
                        .map(|t| defs.get(&t).copied().context("unknown Native target"))
                        .transpose()?;
                    let to = if let Some(peer) = external.remove(&site) {
                        ensure!(to.is_none(), "conflicting Native target");
                        peer
                    } else {
                        to
                    };
                    if conditional.contains(&site) {
                        ensure!(to.is_some(), "unresolved conditional site");
                        modules[i].conditional_sites.insert((line, col));
                    }
                    let callback = callbacks.contains(&site);
                    ensure!(!callback || to.is_some(), "unresolved Native callback");
                    modules[i].functions[j].calls.push(Call {
                        confirmed: false,
                        displaced: None,
                        context_manager: false,
                        file_mode: None,
                        operation: None,
                        effect: None,
                        name: String::new(),
                        line,
                        col,
                        render: false,
                        callback,
                        lambda_body: deferred.contains(&site),
                        via: None,
                        immediate: false,
                        receiver: Receiver::Unknown,
                        to,
                    });
                }
                callbacks.retain(|site| !seen.contains(site));
                ensure!(callbacks.is_empty(), "unknown Native callback site");
                conditional.retain(|site| !seen.contains(site));
                ensure!(conditional.is_empty(), "unknown conditional site");
                ensure!(external.is_empty(), "unknown Native peer site");
                for m in modules {
                    if selected.contains(&m.path) {
                        ensure!(
                            out.modules.insert(m.path.clone(), m).is_none(),
                            "duplicate Native file"
                        );
                    }
                }
            }
            ensure!(
                out.paths.len() > before
                    && selected
                        .iter()
                        .filter(|p| language(p) == Some(lang.as_str()))
                        .all(|p| out.modules.contains_key(*p)),
                "incomplete Native file inventory for {lang}"
            );
        }
        Ok(out)
    }
    pub fn validate_names(&mut self, path: &Path, stamp: u64, text: &str) -> Result<bool> {
        let Some(module) = self.modules.get_mut(path) else {
            return Ok(false);
        };
        if !self
            .draft
            .as_ref()
            .is_some_and(|d| d.valid_source(path, stamp))
        {
            names(module, text)?;
        }
        Ok(true)
    }

    pub fn stage(&mut self, stamps: &BTreeMap<PathBuf, u64>) -> Option<impl FnOnce() + use<>> {
        self.draft.take()?.stage(&self.paths, &self.modules, stamps)
    }

    pub fn link<G: Backend>(&self, g: &mut G, native: &BTreeSet<PathBuf>) {
        if native.is_empty() {
            g.link();
            return;
        }
        g.files.sort_by(|a, b| a.path.cmp(&b.path));
        let paths: HashMap<_, _> = g
            .files
            .iter()
            .enumerate()
            .map(|(i, m)| (m.path.clone(), i))
            .collect();
        // Keep native definitions visible to bridges. Never feed their call sites to a syntax resolver.
        let mut partial = Vec::new();
        let mut saved = Vec::new();
        for (i, m) in g.files.iter_mut().enumerate() {
            if !native.contains(&m.path) {
                continue;
            }
            // Bridge preparation resets link diagnostics, including those on empty modules.
            if m.links_incomplete {
                partial.push(i);
            }
            for (j, f) in m.functions.iter_mut().enumerate() {
                let mut calls = std::mem::take(&mut f.calls);
                for c in &mut calls {
                    c.to =
                        c.to.and_then(|(k, n)| Some((*paths.get(&self.paths[k])?, n)));
                }
                saved.push((i, j, calls));
            }
        }
        g.link_with_resolved(|g| {
            for i in partial {
                g.files[i].links_incomplete = true;
            }
            for (i, j, mut calls) in saved {
                let f = &mut g.files[i].functions[j];
                calls.append(&mut f.calls);
                f.calls = calls;
            }
        });
    }
}
pub(crate) fn names(m: &mut Module, text: &str) -> Result<()> {
    let dart = language(&m.path) == Some("dart");
    let lines: Vec<_> = text.lines().collect();
    for f in &mut m.functions {
        ensure!(f.end <= lines.len(), "Native definition outside source");
        for c in &mut f.calls {
            let line = lines
                .get(c.line - 1)
                .context("Native site outside source")?;
            let start = line
                .char_indices()
                .nth(c.col - 1)
                .context("invalid Native column")?
                .0;
            c.name = line[start..]
                .trim_start_matches("r#")
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_' || (dart && *c == '$'))
                .collect();
            ensure!(!c.name.is_empty(), "invalid Native call name");
        }
    }
    Ok(())
}

#[derive(Debug)]
pub struct Interrupted;
impl std::fmt::Display for Interrupted {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Native analysis interrupted")
    }
}
impl std::error::Error for Interrupted {}
