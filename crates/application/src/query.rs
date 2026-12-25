use super::*;
pub(crate) mod confirmed;
mod effects;
mod explain;
pub use explain::explain;
mod graph;
pub(crate) mod semantic;
pub use graph::indexed;
mod ipc;
mod output;
mod relations;
mod since;
mod suggestions;
pub use since::since;
mod variants;
pub use ipc::ipc;
pub use relations::relations;
use serde::Serialize;
use std::collections::VecDeque;
pub use variants::variant;

#[derive(Default, Serialize, Deserialize, Clone)]
pub struct Report {
    rows: Vec<Row>,
    pub errors: Vec<String>,
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub suggestions: std::collections::BTreeMap<String, Vec<String>>,
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub corrections: std::collections::BTreeMap<String, String>,
    pub omitted: usize,
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    context: output::ContextLines,
    #[serde(default, skip_serializing_if = "output::zero")]
    omitted_context_lines: usize,
    tests: std::collections::BTreeMap<String, usize>,
}
use codegraph_output::{IpcDestination, Row, split_site};
impl Report {
    pub(crate) fn coverage(&mut self, index: &Index, args: &Args) {
        if index.stale_native() {
            self.errors
                .push("Native snapshot stale. Using current Syntax. Run codegraph index.".into());
        }
        let skipped = index
            .skipped()
            .iter()
            .filter(|p| args.lang.as_deref().is_none_or(|l| language(p) == Some(l)))
            .count();
        if skipped > 0 {
            self.errors.push(format!(
                "Incomplete coverage: {skipped} skipped files. Run codegraph index --status --why."
            ));
        }
    }
    pub fn order_by_targets(&mut self, targets: &[String]) {
        let order: HashMap<_, _> = targets
            .iter()
            .enumerate()
            .rev()
            .map(|(n, t)| (t, n))
            .collect();
        self.rows.sort_by_key(|r| order.get(&r.target).copied());
    }
    pub fn merge(&mut self, other: Self, prefix: &Path) {
        self.errors.extend(other.errors);
        self.corrections.extend(other.corrections);
        self.suggestions.extend(other.suggestions);
        self.tests.extend(other.tests);
        self.omitted += other.omitted;
        self.omitted_context_lines += other.omitted_context_lines;
        for (path, lines) in other.context {
            self.context
                .entry(prefix.join(path).display().to_string())
                .or_default()
                .extend(lines);
        }
        for mut row in other.rows {
            if !row.is_indexed() && !prefix.as_os_str().is_empty() && !row.site.is_empty() {
                let test = row.site.starts_with("[test] ");
                let path = prefix.join(row.site.trim_start_matches("[test] "));
                row.site = format!("{}{}", if test { "[test] " } else { "" }, path.display());
            }
            self.rows.push(row);
        }
    }
    // Allocate one row per target per round, retaining the original display order.
    pub fn depth_limit_reached(&self) -> bool {
        self.rows.iter().any(|r| r.detail.ends_with(" depth-limit"))
    }
    pub fn limit(&mut self, limit: usize) {
        self.select(limit, None)
    }
    pub fn limit_query(&mut self, args: &Args) {
        self.select(
            args.batch_limit(),
            (args.agent && args.effects).then_some(args),
        );
    }
    fn select(&mut self, limit: usize, priority: Option<&Args>) {
        if self.rows.len() <= limit {
            return;
        }
        let ranks = self.ranks(priority);
        self.omitted += self.rows.len() - limit;
        let mut order = ranks.into_iter();
        self.rows
            .retain(|_| order.next().is_some_and(|rank| rank < limit));
    }
    fn ranks(&self, priority: Option<&Args>) -> Vec<usize> {
        let mut counts = HashMap::new();
        let mut order = Vec::new();
        let mut ranked: Vec<_> = self.rows.iter().enumerate().collect();
        let batch = priority.is_some()
            && self
                .rows
                .first()
                .is_some_and(|first| self.rows.iter().any(|r| r.target != first.target));
        if let Some(args) = priority {
            let effects = args.agent && args.effects;
            ranked.sort_by_key(|(_, r)| {
                if matches!(r.kind.as_str(), "def" | "variantgraph") {
                    0
                } else if args.focus.as_ref() == Some(&r.symbol) {
                    1
                } else if (batch || effects)
                    && (r.kind.starts_with("1←") || r.kind.starts_with("1→"))
                {
                    2
                } else if r.kind.ends_with("ipc") {
                    3
                } else if effects {
                    r.effect_priority()
                } else if r.kind.contains('?') {
                    5
                } else {
                    4
                }
            });
        }
        for (idx, row) in ranked {
            let (round, bytes) = counts.entry(&row.target).or_insert((0usize, 0usize));
            // Reserve a definition and a direct edge per root. Then favor roots
            // that used fewer bytes. The renderer enforces the exact byte cap.
            let cost = if batch && *round >= 2 {
                2 + *bytes
            } else {
                *round
            };
            order.push((cost, idx));
            *round += 1;
            *bytes += row.kind.len() + row.symbol.len() + row.detail.len() + row.site.len();
        }
        order.sort_unstable();
        let mut ranks = vec![0; self.rows.len()];
        for (rank, (_, idx)) in order.into_iter().enumerate() {
            ranks[idx] = rank;
        }
        ranks
    }
    fn add(
        &mut self,
        args: &Args,
        target: &str,
        kind: &str,
        symbol: &str,
        site: String,
        detail: String,
    ) {
        if !args.tests
            && matches!(args.mode, Mode::Impact | Mode::Callers)
            && site.starts_with("[test] ")
            && kind != "def"
        {
            *self.tests.entry(target.into()).or_default() += 1;
            return;
        }
        // Reserve a bounded pool for Python evidence gathered after the effect walk.
        // The final query limit still applies after merging direct and indirect paths.
        let reserve = if args.agent && args.effects && output::flow_row(kind) {
            48
        } else {
            0
        };
        if self.rows.len() >= args.max_results as usize + reserve {
            self.omitted += 1;
            return;
        }
        self.rows.push(Row {
            target: target.into(),
            kind: kind.into(),
            symbol: symbol.into(),
            site,
            detail,
            ipc: None,
        })
    }
}
fn scan(
    server: &lsp::Server,
    dir: &Path,
    lang: &str,
    name: &str,
    out: &mut Vec<PathBuf>,
    excluded: &codegraph::Exclusions,
) -> Result<()> {
    codegraph::visit(dir, &mut |p| {
        server.check()?;
        if !excluded.matches(p, false)
            && language(p) == Some(lang)
            && codegraph::source::optional(codegraph::source::read(dir, p))
                .is_some_and(|text| text.contains(name))
        {
            out.push(p.to_owned())
        }
        Ok(())
    })
}
fn symbols(items: &Value, parent: &str, owner: &str, name: &str, uri: &str, out: &mut Vec<Value>) {
    for item in items.as_array().into_iter().flatten() {
        let label = item["name"]
            .as_str()
            .unwrap_or("")
            .split('(')
            .next()
            .unwrap_or("");
        let container = item["containerName"].as_str().unwrap_or(parent);
        // In "impl Contract for Type", the method belongs to Type.
        let container = container
            .rsplit_once(" for ")
            .map_or(container, |(_, ty)| ty);
        if label == name
            && (owner.is_empty()
                || container
                    .split(|c: char| !c.is_alphanumeric() && c != '_')
                    .any(|s| s == owner))
        {
            let pos = if item["selectionRange"].is_object() {
                &item["selectionRange"]["start"]
            } else {
                &item["location"]["range"]["start"]
            };
            out.push(json!({"textDocument":{"uri":uri},"position":pos}));
        }
        symbols(&item["children"], label, owner, name, uri, out);
    }
}
fn location(uri: &str, pos: &Value) -> Value {
    json!({"textDocument":{"uri":uri},"position":pos})
}
fn uri_of(p: &Path) -> Result<String> {
    Ok(Url::from_file_path(p)
        .map_err(|_| anyhow::anyhow!("invalid file path"))?
        .to_string())
}
fn utf16(line: &str, col: usize) -> Result<usize> {
    ensure!(
        col >= 1 && col <= line.chars().count() + 1,
        "invalid column"
    );
    Ok(line.chars().take(col - 1).map(char::len_utf16).sum())
}
pub(crate) fn definition_site(item: &Value) -> (&Value, &Value) {
    if item["targetUri"].is_string() {
        (&item["targetUri"], &item["targetSelectionRange"]["start"])
    } else {
        (&item["uri"], &item["range"]["start"])
    }
}
fn key(item: &Value) -> String {
    format!("{}:{}", item["uri"], item["selectionRange"]["start"])
}
impl Project {
    // Synchronization clears edge data on edits, other changes replace Project.
    // Cache positive edges only. Keep storage bounded even on long-lived sessions.
    fn edge_request(&mut self, method: &'static str, params: Value, cache: bool) -> Result<Value> {
        if !cache || self.server.indexing() {
            return self.server.call(method, params);
        }
        self.server.check()?;
        let key = format!("{method}:{params}");
        if let Some(data) = self.edges.get(&key) {
            return Ok(serde_json::from_slice(data)?);
        }
        let result = self.server.call(method, params)?;
        if !self.server.indexing() && result.as_array().is_some_and(|a| !a.is_empty()) {
            let data = serde_json::to_vec(&result)?;
            let size = key.len() + data.len();
            if size <= 256 * 1024 {
                if self.cache_bytes + size > 4 * 1024 * 1024 || self.edges.len() >= 1024 {
                    self.edges.clear();
                    self.cache_bytes = 0;
                }
                self.cache_bytes += size;
                self.edges.insert(key, data);
            }
        }
        Ok(result)
    }

    // Only open documents can receive didChange. A new file, a manifest or an
    // unseen document requires a fresh workspace unless watched-file support is known.
    pub(crate) fn supports_sync(&self) -> bool {
        let sync = &self.server.caps["textDocumentSync"];
        matches!(
            sync.as_u64().or_else(|| sync["change"].as_u64()),
            Some(1 | 2)
        ) && sync["openClose"] != false
    }
    pub(crate) fn synchronize(
        &mut self,
        old: &workspace::Stamp,
        new: &workspace::Stamp,
    ) -> Result<()> {
        ensure!(
            old.boundaries == new.boundaries && old.files.keys().eq(new.files.keys()),
            "workspace layout changed"
        );
        let sync = &self.server.caps["textDocumentSync"];
        let kind = sync.as_u64().or_else(|| sync["change"].as_u64());
        ensure!(self.supports_sync(), "sync unavailable");
        for (path, stamp) in &new.files {
            if old.files.get(path) == Some(stamp) {
                continue;
            }
            let uri = uri_of(path)?;
            ensure!(
                language(path) == Some(self.lang.as_str())
                    && !crate::profiles::policy(&self.lang)
                        .restart_file
                        .is_some_and(|f| path.ends_with(f))
                    && (self.opened.contains(&uri) || crate::profiles::policy(&self.lang).rebase),
                "workspace input changed"
            );
            let text = codegraph::source::read(&self.root, path)?;
            #[cfg(feature = "swift-lsp")]
            if crate::profiles::policy(&self.lang).rebase {
                // A closed document needs didOpen with the prior version
                // before the first didChange. Bound outstanding diagnostics.
                ensure!(
                    self.opened.contains(&uri) || self.opened.len() < 8,
                    "Swift document limit"
                );
                let old_text = self
                    .swift_buffers
                    .prepare(path, &text)
                    .context("full Swift refresh required")?;
                if !self.files.contains_key(&uri) {
                    self.trim_files(old_text.capacity())?;
                    self.file_bytes += old_text.capacity();
                    self.file_order.push_back(uri.clone());
                    self.files.insert(uri.clone(), old_text);
                } else {
                    ensure!(self.files[&uri] == old_text, "stale Swift document");
                }
                self.open(path)?;
            }
            let before = &self.files[&uri];
            if let Some(delta) = &mut self.semantic_delta
                && delta.record(path, before, &text).is_none()
            {
                self.semantic_delta = None;
            }
            let bytes = self.file_bytes - before.capacity() + text.capacity();
            ensure!(bytes <= 8 * 1024 * 1024, "document cache full");
            let mut change = json!({"text":text});
            if kind == Some(2) {
                let tail = before.rsplit('\n').next().unwrap_or("");
                change["range"] = json!({"start":{"line":0,"character":0},
                    "end":{"line":before.matches('\n').count(),"character":tail.encode_utf16().count()}});
            }
            self.version = self
                .version
                .checked_add(1)
                .context("document version exhausted")?;
            self.server.notify("textDocument/didChange",json!({"textDocument":{"uri":uri,"version":self.version},"contentChanges":[change]}))?;
            #[cfg(feature = "swift-lsp")]
            if crate::profiles::policy(&self.lang).rebase {
                codegraph_swift_lsp::changed(&mut self.server, &uri)?;
            }
            self.test_scopes.remove(&uri);
            self.line_blocks.remove(&uri);
            self.file_bytes = bytes;
            self.files.insert(uri, text);
        }
        #[cfg(feature = "swift-lsp")]
        if crate::profiles::policy(&self.lang).rebase {
            codegraph_swift_lsp::confirm_edits(&mut self.server)?;
        }
        self.edges.clear();
        self.cache_bytes = 0;
        Ok(())
    }

    // FIFO eviction also bounds the number of documents retained by the server.
    // An oversized document can live through its current use only.
    pub(crate) fn trim_files(&mut self, incoming: usize) -> Result<()> {
        while self.file_bytes + incoming > 8 * 1024 * 1024 || self.files.len() >= 128 {
            let Some(uri) = self.file_order.pop_front() else {
                break;
            };
            self.test_scopes.remove(&uri);
            self.line_blocks.remove(&uri);
            if let Some(buffer) = self.files.remove(&uri) {
                self.file_bytes -= buffer.capacity();
            }
            if self.opened.remove(&uri) {
                self.server
                    .notify("textDocument/didClose", json!({"textDocument":{"uri":uri}}))?;
            }
        }
        Ok(())
    }
    pub(crate) fn source(&mut self, uri: &str) -> Result<&str> {
        if !self.files.contains_key(uri) {
            let p = Url::parse(uri)?
                .to_file_path()
                .map_err(|_| anyhow::anyhow!("invalid URI"))?;
            let text = codegraph::source::read(&self.root, &p)?;
            self.trim_files(text.capacity())?;
            self.file_bytes += text.capacity();
            self.file_order.push_back(uri.into());
            self.files.insert(uri.into(), text);
        }
        Ok(&self.files[uri])
    }
    // Store only every 64th offset. Evict these with the document.
    fn source_line(&mut self, uri: &str, row: usize) -> Result<&str> {
        self.source(uri)?;
        let text = &self.files[uri];
        let blocks = self
            .line_blocks
            .entry(uri.to_owned())
            .or_insert_with(|| vec![0]);
        while blocks.len() <= row / 64 {
            let start = *blocks.last().context("missing line block")?;
            let offset = text[start..]
                .match_indices('\n')
                .nth(63)
                .context("line outside file")?
                .0;
            blocks.push(start + offset + 1);
        }
        text[blocks[row / 64]..]
            .lines()
            .nth(row % 64)
            .context("line outside file")
    }
    pub(super) fn open(&mut self, file: &Path) -> Result<String> {
        ensure!(
            file.starts_with(&self.root) && language(file) == Some(self.lang.as_str()),
            "target outside workspace or wrong language"
        );
        let uri = uri_of(file)?;
        if !self.opened.contains(&uri) {
            self.source(&uri)?;
            let id = crate::profiles::policy(&self.lang)
                .document_id
                .and_then(|id| id(file))
                .unwrap_or(&self.lang);
            let text = &self.files[&uri];
            let params =
                json!({"textDocument":{"uri":uri,"version":1,"languageId":id,"text":text}});
            self.server.notify("textDocument/didOpen", params)?;
            self.opened.insert(uri.clone());
        }
        Ok(uri)
    }
    pub(crate) fn excluded_uri(&self, uri: &str) -> bool {
        self.excluded.active()
            && Url::parse(uri)
                .ok()
                .and_then(|u| u.to_file_path().ok())
                .is_some_and(|p| self.excluded.matches(&p, false))
    }
    pub(crate) fn site(&mut self, uri: &str, pos: &Value) -> Result<(String, String)> {
        let file = Url::parse(uri)?
            .to_file_path()
            .map_err(|_| anyhow::anyhow!("invalid location"))?;
        let path = file
            .strip_prefix(&self.root)
            .unwrap_or(&file)
            .display()
            .to_string();
        let row = pos["line"].as_u64().context("missing line")? as usize;
        let ch = pos["character"].as_u64().context("missing column")? as usize;
        if !file.starts_with(&self.root) || file.canonicalize().ok().as_ref() != Some(&file) {
            return Ok((format!("{}:{}:{}", path, row + 1, ch + 1), String::new()));
        }
        let line = self.source_line(uri, row)?;
        let snippet = line.trim().chars().take(140).collect();
        let prefix = String::from_utf16(&line.encode_utf16().take(ch).collect::<Vec<_>>())?;
        let col = prefix.chars().count() + 1;
        let mut test = codegraph::is_test_file(Path::new(&path));
        if !test && codegraph_languages::source_rules(&file).test_item.is_some() {
            if !self.test_scopes.contains_key(uri) {
                self.test_scopes.insert(
                    uri.into(),
                    codegraph::TestScopes::parse(&file, &self.files[uri])?,
                );
            }
            test = self.test_scopes[uri].contains(row, prefix.len());
        }
        Ok((
            format!(
                "{}{}:{}:{}",
                if test { "[test] " } else { "" },
                path,
                row + 1,
                col
            ),
            snippet,
        ))
    }
    fn resolve(&mut self, target: &str, args: &Args, index: Option<&Index>) -> Result<Value> {
        if let Some((file, row, col)) = position(target) {
            let uri = self.open(
                &args
                    .root
                    .as_deref()
                    .unwrap_or(Path::new("."))
                    .join(file)
                    .canonicalize()?,
            )?;
            let line = self
                .source(&uri)?
                .lines()
                .nth(row.checked_sub(1).context("invalid row")?)
                .context("invalid row")?;
            return Ok(location(
                &uri,
                &json!({"line":row-1,"character":utf16(line,col)?}),
            ));
        }
        let (owner, name) = target.rsplit_once('.').unwrap_or(("", target));
        let mut files = vec![];
        if let Some(index) = index {
            index.visit(&self.root, name, &mut |p| {
                self.server.check()?;
                if language(p) == Some(&self.lang)
                    && codegraph::source::optional(codegraph::source::read(&self.root, p))
                        .is_some_and(|s| s.contains(name))
                {
                    files.push(p.to_owned());
                }
                Ok(())
            })?;
        } else {
            scan(
                &self.server,
                &self.root,
                &self.lang,
                name,
                &mut files,
                &self.excluded,
            )?;
        }
        files.sort();
        let mut matches = vec![];
        for p in files {
            let uri = self.open(&p)?;
            let items = self.server.call(
                "textDocument/documentSymbol",
                json!({"textDocument":{"uri":uri}}),
            )?;
            let module = codegraph::graph::file_module(&p).unwrap_or("");
            symbols(&items, module, owner, name, &uri, &mut matches);
        }
        ensure!(
            !matches.is_empty(),
            "no matching document symbol; try FILE:LINE:COLUMN"
        );
        // Imports can be document symbols too. Collapse only proven aliases.
        if matches.len() > 1 && codegraph_languages::query(&self.lang).resolve_imports {
            let mut definitions = Vec::new();
            for m in &matches {
                let result = self.server.call("textDocument/definition", m.clone())?;
                let Some([def]) = result.as_array().map(Vec::as_slice) else {
                    break;
                };
                let (uri, pos) = definition_site(def);
                let Some(uri) = uri.as_str() else {
                    break;
                };
                definitions.push(location(uri, pos));
            }
            if definitions.len() == matches.len()
                && definitions.iter().all(|v| v == &definitions[0])
            {
                return Ok(definitions.remove(0));
            }
        }
        if matches.len() > 1 {
            let mut sites = vec![];
            for m in matches.iter().take(6) {
                sites.push(
                    self.site(
                        m["textDocument"]["uri"].as_str().context("uri")?,
                        &m["position"],
                    )?
                    .0,
                )
            }
            bail!("ambiguous ({}): {}", matches.len(), sites.join(", "))
        }
        Ok(matches.remove(0))
    }
    fn references(
        &mut self,
        mut loc: Value,
        mut visit: impl FnMut(&mut Self, &str, &Value) -> Result<()>,
    ) -> Result<()> {
        // TypeScript 7 groups imported bindings with declarations. Resolve the actual
        // definition first, since the query may point at an import or a use.
        let mut definitions = Vec::new();
        let provider = &self.server.caps["definitionProvider"];
        if codegraph_languages::query(&self.lang).resolve_imports
            && (provider == true || provider.is_object())
        {
            let reply = self.server.call("textDocument/definition", loc.clone())?;
            for d in reply
                .as_array()
                .map_or(std::slice::from_ref(&reply), Vec::as_slice)
            {
                let (uri, start) = definition_site(d);
                if uri.is_string() && start.is_object() {
                    definitions.push((uri.clone(), start.clone()));
                }
            }
        }
        loc["context"] = json!({"includeDeclaration":!definitions.is_empty()});
        let refs = self.server.call("textDocument/references", loc)?;
        let mut seen = HashSet::new();
        let resolve_imports = codegraph_languages::query(&self.lang).resolve_imports;
        refs.as_array()
            .into_iter()
            .flatten()
            .filter(|r| {
                let uri = &r["uri"];
                let pos = &r["range"]["start"];
                !resolve_imports
                    || (!definitions.iter().any(|(u, p)| u == uri && p == pos)
                        && seen.insert((
                            uri.as_str(),
                            pos["line"].as_u64(),
                            pos["character"].as_u64(),
                        )))
            })
            .try_for_each(|r| {
                if r["uri"].as_str().is_some_and(|s| self.excluded_uri(s)) {
                    return Ok(());
                }
                visit(
                    self,
                    r["uri"].as_str().context("reference URI")?,
                    &r["range"]["start"],
                )
            })
    }
    pub fn query(
        &mut self,
        target: &str,
        args: &Args,
        out: &mut Report,
        index: Option<&Index>,
    ) -> Result<()> {
        self.server.check()?;
        if let (Some(i), Some(base)) = (index, args.root.as_deref())
            && codegraph_languages::query(&self.lang).hybrid
            && let Some(hybrid) = graph::indexed(
                i,
                base,
                &(self.root.clone(), self.lang.clone()),
                target,
                args,
                Some(self),
            )
        {
            ensure!(!self.server.indexing(), "indexing incomplete");
            *out = hybrid;
            return Ok(());
        }
        let loc = self.resolve(target, args, index)?;
        if args.mode != Mode::Def {
            crate::profiles::policy(&self.lang)
                .sync(&mut |method, params| self.server.call(method, params))?;
        }
        let before = out.rows.len();
        match args.mode {
            Mode::Def => {
                let source = if self.evidence.is_some() {
                    self.location_site(&loc)
                } else {
                    None
                };
                let res = self.server.call("textDocument/definition", loc)?;
                for d in res
                    .as_array()
                    .map_or(std::slice::from_ref(&res), Vec::as_slice)
                    .iter()
                    .filter(|v| !v.is_null())
                {
                    let (uri, pos) = definition_site(d);
                    if uri.as_str().is_some_and(|s| self.excluded_uri(s)) {
                        continue;
                    }
                    let (site, text) = self.site(uri.as_str().context("definition URI")?, pos)?;
                    if let (Some(evidence), Some(source), Some(base)) =
                        (&mut self.evidence, &source, args.root.as_deref())
                        && res.as_array().is_none_or(|items| items.len() == 1)
                    {
                        evidence.link(&self.root, base, source, &site);
                    }
                    out.add(args, target, "def", "", site, text);
                }
            }
            Mode::Refs => {
                if let Some(index) = index
                    && codegraph::bridges::backend(&self.lang)
                {
                    out.incoming_ipc(
                        index,
                        args,
                        target,
                        &loc["textDocument"]["uri"],
                        &loc["position"],
                        None,
                    );
                }
                let definition = if self.evidence.is_some() {
                    self.location_site(&loc)
                } else {
                    None
                };
                let mut sites = Vec::new();
                self.references(loc, |p, uri, pos| {
                    if out.rows.len() >= args.max_results as usize {
                        out.omitted += 1;
                    } else {
                        let (site, text) = p.site(uri, pos)?;
                        if definition.is_some() {
                            sites.push(site.clone());
                        }
                        out.add(args, target, "ref", "", site, text);
                    }
                    Ok(())
                })?;
                if let (Some(def), Some(base), Some(i)) = (definition, args.root.as_deref(), index)
                    && out.omitted == 0
                {
                    self.learn_references(base, i, &def, sites);
                }
            }
            Mode::Impact
                if args.include_possible && codegraph_languages::query(&self.lang).hybrid =>
            {
                self.walk(target, args, out, loc.clone(), index)?;
                self.implementations(loc, args, target, out)?;
            }
            _ => self.walk(target, args, out, loc, index)?,
        }
        ensure!(!self.server.indexing(), "indexing incomplete");
        if crate::profiles::policy(&self.lang).rebase && args.mode != Mode::Def {
            return Ok(());
        }
        if out.rows.len() == before && out.omitted == 0 && !out.tests.contains_key(target) {
            out.add(args, target, "none", "", String::new(), String::new())
        }
        Ok(())
    }
    fn implementations(
        &mut self,
        loc: Value,
        args: &Args,
        target: &str,
        out: &mut Report,
    ) -> Result<()> {
        let provider = &self.server.caps["implementationProvider"];
        if !(provider == true || provider.is_object()) || out.omitted > 0 {
            return Ok(());
        }
        let reply =
            self.edge_request("textDocument/implementation", loc.clone(), !args.no_index)?;
        let mut sites = HashSet::new();
        for item in reply
            .as_array()
            .map_or(std::slice::from_ref(&reply), Vec::as_slice)
            .iter()
            .filter(|i| !i.is_null())
        {
            let (uri, pos) = definition_site(item);
            if *uri == loc["textDocument"]["uri"] && *pos == loc["position"] {
                continue;
            }
            if uri.as_str().is_some_and(|s| self.excluded_uri(s)) {
                continue;
            }
            let (site, line) = self.site(uri.as_str().context("implementation URI")?, pos)?;
            if !sites.insert(site.clone()) {
                continue;
            }
            if let Some(row) = out
                .rows
                .iter_mut()
                .find(|r| r.kind == "ref" && r.site == site && r.target == target)
            {
                row.kind = "impl?".into();
                row.symbol = target.into();
            } else {
                out.add(args, target, "impl?", target, site, line);
            }
            if out.omitted > 0 {
                break;
            }
        }
        Ok(())
    }
    fn walk(
        &mut self,
        target: &str,
        args: &Args,
        out: &mut Report,
        loc: Value,
        index: Option<&Index>,
    ) -> Result<()> {
        let impact = args.mode == Mode::Impact;
        let outgoing = args.mode == Mode::Callees;
        let cap = &self.server.caps["callHierarchyProvider"];
        ensure!(
            cap == true || cap.is_object(),
            "unsupported call hierarchy; use refs"
        );
        let prepared = self.server.call("textDocument/prepareCallHierarchy", loc)?;
        let items = prepared.as_array().context("no call hierarchy item")?;
        ensure!(
            items.len() == 1,
            "{} hierarchy items; specify a unique function",
            items.len()
        );
        let root = &items[0];
        let mut seen = HashSet::from([key(root)]);
        let mut queue = VecDeque::from([(root.clone(), 0)]);
        let mut leaves = vec![];
        while let Some((item, depth)) = queue.pop_front() {
            let uri = item["uri"].as_str().context("item URI")?;
            if self.excluded_uri(uri) {
                continue;
            }
            let name = item["name"].as_str().context("item name")?;
            let pos = &item["selectionRange"]["start"];
            if depth == 0 && impact {
                let (site, line) = self.site(uri, pos)?;
                out.add(args, target, "def", name, site, line)
            }
            if let Some(index) = index
                && !outgoing
                && codegraph::bridges::backend(&self.lang)
            {
                out.incoming_ipc(index, args, target, &item["uri"], pos, Some(depth + 1));
            }
            let method = if outgoing {
                "callHierarchy/outgoingCalls"
            } else {
                "callHierarchy/incomingCalls"
            };
            let calls = self.edge_request(method, json!({"item":item}), index.is_some())?;
            ensure!(
                calls.is_array() || calls.is_null(),
                "invalid hierarchy response"
            );
            let mut sites = HashSet::new();
            let mut python_sites = HashSet::new();
            for c in calls.as_array().into_iter().flatten() {
                if out.omitted > 0 {
                    out.omitted += c["fromRanges"].as_array().map_or(1, Vec::len);
                    continue;
                }
                let next = &c[if outgoing { "to" } else { "from" }];
                if next["uri"].as_str().is_some_and(|s| self.excluded_uri(s)) {
                    continue;
                }
                let id = key(next);
                let repeat = !seen.insert(id.clone());
                let child = next["name"].as_str().context("caller name")?;
                let child = Path::new(child)
                    .strip_prefix(&self.root)
                    .ok()
                    .and_then(Path::to_str)
                    .unwrap_or(child);
                let source = if outgoing {
                    uri
                } else {
                    next["uri"].as_str().context("caller URI")?
                };
                let mark = if id == key(&item) {
                    " recursive"
                } else if repeat {
                    " shared"
                } else if depth + 1 == args.depth {
                    " depth-limit"
                } else {
                    ""
                };
                let ranges = c["fromRanges"].as_array().context("missing call ranges")?;
                ensure!(!ranges.is_empty(), "missing call site for {child}");
                for (index, r) in ranges.iter().enumerate() {
                    if out.omitted > 0 {
                        out.omitted += ranges.len() - index;
                        break;
                    }
                    let (site, _) = self.site(source, &r["start"])?;
                    // ty may return the same source range for every overload.
                    if codegraph_languages::query(&self.lang).unique_sites
                        && !python_sites.insert((next["uri"].as_str(), child, site.clone()))
                    {
                        continue;
                    }
                    if self.evidence.is_some()
                        && let Some(base) = args.root.as_deref()
                    {
                        let dest = if outgoing { next } else { &item };
                        if let Some(u) = dest["uri"].as_str()
                            && let Ok((to, _)) = self.site(u, &dest["selectionRange"]["start"])
                            && let Some(evidence) = &mut self.evidence
                        {
                            evidence.link(&self.root, base, &site, &to);
                        }
                    }
                    sites.insert(site.clone());
                    out.add(
                        args,
                        target,
                        &format!("{}{}", depth + 1, if outgoing { "→" } else { "←" }),
                        child,
                        site,
                        format!("{} {name}{mark}", if outgoing { "from" } else { "calls" }),
                    );
                }
                if out.omitted > 0 {
                    continue;
                }
                let test_only = !args.tests
                    && !outgoing
                    && next["uri"].as_str().is_some_and(|u| {
                        self.site(u, &next["selectionRange"]["start"])
                            .is_ok_and(|(p, _)| p.starts_with("[test] "))
                    });
                if !repeat && !test_only && depth + 1 < args.depth {
                    queue.push_back((next.clone(), depth + 1))
                }
            }
            if impact && (depth == 0 || calls.as_array().is_none_or(Vec::is_empty)) {
                leaves.push((name.to_owned(), location(uri, pos), sites));
            }
            if out.omitted > 0 {
                break;
            }
        }
        for (name, loc, sites) in leaves {
            if out.omitted > 0 {
                break;
            }
            self.references(loc, |p, uri, pos| {
                if out.omitted > 0 {
                    return Ok(());
                }
                let (site, line) = p.site(uri, pos)?;
                let row = pos["line"].as_u64().context("missing row")? as usize;
                if !sites.contains(&site) {
                    let probe = codegraph_languages::query(&p.lang).immediate_callbacks
                        && !site.starts_with("[test] ");
                    out.add(args, target, "ref", &name, site, line);
                    if probe && out.omitted == 0 {
                        for (site, line) in p.callback(&name, uri, row)? {
                            out.add(args, target, "callback?", &name, site, line)
                        }
                    }
                }
                Ok(())
            })?;
        }
        if let Some(index) = index
            && !outgoing
        {
            graph::follow(out, index, args, target);
        }
        Ok(())
    }
}

trait EffectPriority {
    fn effect_priority(&self) -> u8;
}
impl EffectPriority for Row {
    // Keep rows intact and in source order. Rank only when a limit forces selection.
    fn effect_priority(&self) -> u8 {
        match self.kind.as_str() {
            "guard?effectgraph" => 4,
            "shared?effectgraph" => 5,
            "flow?effectgraph" | "peer-flow?effectgraph" => {
                if self.detail.contains("if→") {
                    6
                } else if self.detail.contains("(0o") {
                    7
                } else if self.detail.contains("except@") || self.detail.contains("finally@") {
                    9
                } else {
                    10
                }
            }
            "write?effectgraph"
            | "delete?effectgraph"
            | "state?effectgraph"
            | "database?effectgraph"
            | "event?effectgraph"
            | "network?effectgraph"
            | "process?effectgraph" => 8,
            _ if self.kind.contains('?') => 12,
            _ => 11,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unicode_columns_are_one_based_and_bounded() {
        assert_eq!(utf16("α😀x", 3).unwrap(), 3);
        assert!(utf16("abc", 0).is_err());
        assert!(utf16("abc", 5).is_err());
    }
}
