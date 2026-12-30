//! Per-language additions from live queries. These never stand in for a full
//! indexing pass. Only coordinates that match the current graph are replayed.
use super::*;

pub(crate) fn path(base: &Path, root: &Path, lang: &str) -> Result<PathBuf> {
    super::layer_path(base, root, lang, "dynamic")
}

#[derive(Default)]
pub(crate) struct Evidence {
    links: Vec<(Point, Point)>,
    refs: Vec<(Point, Point, bool)>,
    covered: Vec<Point>,
    overflow: bool,
}

fn point(file: &str, root: &Path, base: &Path) -> Option<Point> {
    let (path, line, col) = position(file.trim_start_matches("[test] "))?;
    let absolute = root.join(path);
    if !absolute.starts_with(root) {
        return None;
    }
    Some(Point(
        absolute.strip_prefix(base).ok()?.to_owned(),
        line,
        col,
    ))
}

impl Evidence {
    fn room(&mut self) -> bool {
        self.overflow |= self.links.len() + self.refs.len() + self.covered.len() >= 8192;
        !self.overflow
    }
    pub(crate) fn probe(&mut self, g: &Graph, from: Id, line: usize, col: usize, to: Id) {
        if self.room() {
            self.links.push((
                Point(g.files[from.0].path.clone(), line, col),
                Point::of(g, to),
            ));
        }
    }
    pub(crate) fn link(&mut self, root: &Path, base: &Path, site: &str, to: &str) {
        if self.room()
            && let (Some(site), Some(to)) = (point(site, root, base), point(to, root, base))
        {
            self.links.push((site, to));
        }
    }
    pub(crate) fn references(&mut self, root: &Path, base: &Path, def: &str, sites: Vec<String>) {
        let Some(def) = point(def, root, base) else {
            return;
        };
        if !self.room() {
            return;
        }
        self.covered.push(def.clone());
        for site in sites {
            let Some(source) = point(&site, root, base) else {
                self.overflow = true;
                return;
            };
            if source != def && self.room() {
                self.refs
                    .push((source, def.clone(), site.starts_with("[test] ")));
            }
        }
    }
    pub(crate) fn commit(self, p: &Project, args: &Args, index: &Index) -> Result<()> {
        if self.overflow || self.links.is_empty() && self.covered.is_empty() {
            return Ok(());
        }
        let base = args.root.as_deref().context("missing project root")?;
        let (root, lang) = (&p.root, p.lang.as_str());
        let (key, profile) = args.snapshot.context("missing query snapshot")?;
        ensure!(
            index.semantic_key(lang) == key && !p.server.indexing(),
            "unstable query snapshot"
        );
        let g = index.graph()?;
        let members = workspace::Membership::load(root, lang);
        let local = |file: &Path| {
            language(file) == Some(lang) && members.owns(root, &base.join(file), lang)
        };
        let files: HashSet<_> = g
            .files
            .iter()
            .filter(|m| local(&m.path) && !m.incomplete)
            .map(|m| &m.path)
            .collect();
        let touched: HashSet<_> = self.links.iter().map(|(s, _)| &s.0).collect();
        let mut defs: HashMap<_, _> = g
            .definitions()
            .filter(|(id, _)| files.contains(&g.files[id.0].path))
            .map(|(id, f)| ((&g.files[id.0].path, f.line, f.col), Some(id)))
            .collect();
        let mut sites: HashMap<_, _> = g
            .definitions()
            .filter(|(id, _)| touched.contains(&g.files[id.0].path))
            .flat_map(|(id, f)| {
                f.calls
                    .iter()
                    .map(move |c| ((&g.files[id.0].path, c.line, c.col), Some(c)))
            })
            .collect();
        if codegraph::graph::resources::supports(lang) {
            for m in g.files.iter().filter(|m| files.contains(&m.path)) {
                for r in &m.relations {
                    let key = (&m.path, r.line, r.column);
                    match r.kind.as_str() {
                        "custom-property" | "selector" | "dom-id" => {
                            defs.insert(key, None);
                        }
                        "property-use" | "dom-class" => {
                            sites.insert(key, None);
                        }
                        _ => {}
                    }
                }
            }
        }
        let known = |d: &Point| defs.contains_key(&(&d.0, d.1, d.2));
        let mut covered: HashSet<_> = self.covered.into_iter().filter(known).collect();
        for (s, d, _) in &self.refs {
            if !files.contains(&s.0) {
                covered.remove(d);
            }
        }
        let mut links = HashMap::new();
        for (s, d) in self.links {
            if files.contains(&s.0)
                && let Some(&target) = defs.get(&(&d.0, d.1, d.2))
                && let Some(&site) = sites.get(&(&s.0, s.1, s.2))
                && (lang != "dart" || target.is_some_and(|id| dart_callable(g, id, site)))
            {
                links
                    .entry(s)
                    .and_modify(|other: &mut Option<Point>| {
                        if other.as_ref() != Some(&d) {
                            *other = None;
                        }
                    })
                    .or_insert(Some(d));
            }
        }
        if links.is_empty() && covered.is_empty() {
            return Ok(());
        }
        let file = path(base, root, lang)?;
        // Serialize concurrent additions without blocking the syntax writer during LSP work.
        let dir = fs::File::open(Index::cache_dir(base)?)?;
        dir.lock()?;
        let mut layer = read(&file)
            .ok()
            .filter(|l| l.key == key && l.settings == profile)
            .unwrap_or_else(|| Layer {
                key,
                settings: profile,
                partial: Some(vec![]),
                ..Default::default()
            });
        let refs = layer.references.get_or_insert_default();
        refs.retain(|(_, d, _)| !covered.contains(d));
        refs.extend(
            self.refs
                .into_iter()
                .filter(|(_, d, _)| covered.contains(d)),
        );
        let previous = layer.partial.get_or_insert_default();
        previous.retain(|d| !covered.contains(d));
        previous.extend(covered);
        layer.calls.retain(|(s, _)| !links.contains_key(s));
        layer
            .calls
            .extend(links.into_iter().filter_map(|(s, d)| Some((s, d?))));
        let mut definitions: HashSet<_> = previous.iter().cloned().collect();
        definitions.extend(layer.calls.iter().map(|(_, d)| d.clone()));
        layer.definitions = definitions.into_iter().collect();
        publish(base, &file, layer, || {
            ensure!(
                Index::current(base)?.semantic_key(lang) == key
                    && settings(base, root, lang, args, index)? == profile
                    && p.command_id.is_some()
                    && p.command_id
                        == Config::load(base, args.config.as_deref())?.identity(lang, root)
                    && session::shared::query_policies(
                        base,
                        &crate::settings::options(base, args.config.as_deref())?
                    )?
                    .get(lang)
                        == Some(&analysis::Policy::Dynamic),
                "discarded obsolete dynamic evidence"
            );
            Ok(())
        })
    }
}

pub(crate) fn snapshot(base: &Path, ws: &workspace::Workspace, args: &Args) -> Option<(u64, u64)> {
    if !args.saved(&ws.1) || args.policy(&ws.1) != analysis::Policy::Dynamic {
        return None;
    }
    let index = Index::current(base).ok()?;
    Some((
        index.semantic_key(&ws.1),
        settings(base, &ws.0, &ws.1, args, &index).ok()?,
    ))
}

impl Project {
    pub(crate) fn location_site(&mut self, loc: &Value) -> Option<String> {
        self.site(loc["textDocument"]["uri"].as_str()?, &loc["position"])
            .ok()
            .map(|(s, _)| s)
    }
    pub(crate) fn learn_references(
        &mut self,
        base: &Path,
        index: &Index,
        def: &str,
        sites: Vec<String>,
    ) {
        let Ok(g) = index.graph() else { return };
        let Some(target) = point(def, &self.root, base) else {
            return;
        };
        if codegraph::graph::resources::supports(&self.lang) {
            if let Some(evidence) = &mut self.evidence {
                evidence.references(&self.root, base, def, sites);
            }
            return;
        }
        if !g.definitions().any(|(id, f)| {
            g.files[id.0].path == target.0 && (f.line, f.col) == (target.1, target.2)
        }) {
            // A binding may have fewer references than its declaration.
            // For a query at a use, save just the checked call edge.
            if let Some((id, call)) = g.definitions().find_map(|(id, f)| {
                if g.files[id.0].path != target.0 {
                    return None;
                }
                f.calls
                    .iter()
                    .find(|c| (c.line, c.col) == (target.1, target.2))
                    .map(|c| (id, c))
            }) {
                self.probe(g, base, id, call);
            }
            return;
        }
        // A reference alone is not a call. Ask for a unique definition only at
        // unresolved parser call sites. Keep the same probe budget as traversal.
        let mut candidates: HashMap<_, HashSet<_>> = HashMap::new();
        for Point(path, line, col) in sites.iter().filter_map(|s| point(s, &self.root, base)) {
            candidates.entry(path).or_default().insert((line, col));
        }
        let mut budget = 12;
        'functions: for (id, f) in g.definitions() {
            let path = &g.files[id.0].path;
            let Some(positions) = candidates.get(path) else {
                continue;
            };
            for c in &f.calls {
                if !positions.contains(&(c.line, c.col))
                    || c.to.is_some_and(|to| Point::of(g, to) == target)
                {
                    continue;
                }
                if budget == 0 {
                    break 'functions;
                }
                budget -= 1;
                self.probe(g, base, id, c);
            }
        }
        if let Some(evidence) = &mut self.evidence {
            evidence.references(&self.root, base, def, sites);
        }
    }
}
