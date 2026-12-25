extern crate codegraph_analysis as codegraph;
use codegraph::{Index, language};
mod analysis;
mod callback;
mod dev;
mod doctor;
mod indexer;
mod journal;
mod logging;
mod lsp;
mod native;
mod profiles;

mod query;
mod session;
mod settings;
mod skill;
#[cfg(feature = "swift-lsp")]
use codegraph_swift_lsp as swift;
#[cfg(feature = "typescript-lsp")]
use codegraph_typescript_lsp as typescript;
mod workspace;
use anyhow::{Context, Result, bail, ensure};
#[cfg(test)]
use clap::Parser;
use clap::ValueEnum;
use serde::Deserialize;
use serde_json::{Value, json};
use std::fs;
use std::time::Instant;
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
};
use url::Url;

use codegraph_cli::{Args, Mode};
use query::semantic::LayerQuery;
trait Destination {
    fn destination(&self, call: &codegraph::graph::Call) -> Option<codegraph::graph::Id>;
}
impl Destination for Args {
    // Preserve the pre-policy contract for inferred methods and --safe.
    fn destination(&self, call: &codegraph::graph::Call) -> Option<codegraph::graph::Id> {
        if call
            .legacy_receiver_language()
            .is_some_and(|lang| self.policy(lang) == analysis::Policy::Legacy)
            && !call.confirmed
        {
            None
        } else {
            call.to
        }
    }
}

#[derive(Deserialize, Hash)]
#[serde(deny_unknown_fields)]
struct Config {
    #[serde(skip)]
    commands: std::collections::BTreeMap<String, Vec<String>>,
    typescript: Option<Vec<String>>,
    #[cfg(feature = "swift-lsp")]
    swift: swift::Settings,
    prefer_project_tsc: bool,
    #[serde(default)]
    trusted_projects: Vec<PathBuf>,
}
impl Config {
    #[cfg(feature = "typescript-lsp")]
    fn trusted_tsc(&self, root: &Path) -> bool {
        typescript::trusted(root, self.prefer_project_tsc, &self.trusted_projects)
    }
    // Identify the server without executing a version probe on offline queries.
    fn identity(&self, lang: &str, root: &Path) -> Option<u64> {
        codegraph_languages::provider(lang)?;
        #[cfg(feature = "swift-lsp")]
        if crate::profiles::policy(lang).rebase {
            return workspace::command_id(
                root,
                &self.swift.server_args(root, false, logging::error).ok()?,
            );
        }
        if let Some(command) = self.commands.get(lang) {
            return workspace::command_id(root, command);
        }
        if lang != "typescript" {
            return None;
        }
        #[cfg(not(feature = "typescript-lsp"))]
        {
            None
        }
        #[cfg(feature = "typescript-lsp")]
        {
            let cmd = typescript::identity_command(
                root,
                self.trusted_tsc(root),
                self.typescript.as_deref(),
            )?;
            workspace::command_id(root, &cmd)
        }
    }
    fn command(self, lang: &str, root: &Path) -> Result<Vec<String>> {
        let _ = root;
        ensure!(
            codegraph_languages::provider(lang).is_some(),
            "unsupported server: {lang}"
        );
        match lang {
            l if self.commands.contains_key(l) => Ok(self.commands[l].clone()),
            #[cfg(feature = "swift-lsp")]
            "swift" => self.swift.server_args(root, true, logging::error),
            #[cfg(feature = "typescript-lsp")]
            "typescript" => typescript::command(root, self.trusted_tsc(root), self.typescript),
            _ => bail!("unsupported server: {lang}"),
        }
    }
}
fn position(s: &str) -> Option<(&Path, usize, usize)> {
    let (a, c) = s.rsplit_once(':')?;
    let (f, l) = a.rsplit_once(':')?;
    Some((Path::new(f), l.parse().ok()?, c.parse().ok()?))
}
struct Project {
    evidence: Option<query::semantic::dynamic::Evidence>,
    #[cfg(feature = "swift-lsp")]
    swift_buffers: query::semantic::Buffers,
    semantic_delta: Option<query::semantic::Delta>,
    // Retained only in a worker with a matching workspace stamp and publication.
    retained: Option<(codegraph::Generation, Index)>,
    excluded: codegraph::Exclusions,
    root: PathBuf,
    lang: String,
    server: lsp::Server,
    command_id: Option<u64>,
    opened: HashSet<String>,
    edges: HashMap<String, Vec<u8>>,
    cache_bytes: usize,
    version: i32,
    files: HashMap<String, String>,
    file_order: std::collections::VecDeque<String>,
    file_bytes: usize,
    line_blocks: HashMap<String, Vec<usize>>,
    test_scopes: HashMap<String, codegraph::TestScopes>,
}
impl Project {
    fn start(
        root: &Path,
        lang: &str,
        cmd: &[String],
        args: &Args,
        client: Option<std::fs::File>,
    ) -> Result<Self> {
        ensure!(args.live(lang), "server disabled for {lang}");
        let lang = codegraph_languages::provider(lang)
            .context("unknown language")?
            .name;
        let command_id = workspace::command_id(root, cmd);
        #[cfg(not(feature = "swift-lsp"))]
        let package = None;
        #[cfg(feature = "swift-lsp")]
        let package = if crate::profiles::policy(lang).rebase {
            swift::Package::prepare(args.root.as_deref().unwrap_or(root), root)
                .map(|p| p.map(|v| Box::new(v) as Box<dyn codegraph_lsp::Mapping>))
                .inspect_err(|e| logging::error("swift_package", e))?
        } else {
            None
        };
        #[cfg(feature = "swift-lsp")]
        let prepare_index = package.is_some();
        let deadline = Instant::now() + std::time::Duration::from_secs(args.timeout);
        let server = match lang {
            #[cfg(feature = "rust-lsp")]
            "rust" => {
                let default = [codegraph_rust_lsp::ADAPTER];
                let ids = args
                    .adapters
                    .get(lang)
                    .map(Vec::as_slice)
                    .unwrap_or(&default);
                lsp::adapter::connect(args, root, command_id, || {
                    lsp::adapter::select(ids, |id| {
                        ensure!(Instant::now() < deadline, "server selection timed out");
                        let server = lsp::Server::start(
                            cmd,
                            root,
                            lang,
                            deadline,
                            lsp::profile(lang, id.clone(), None),
                            client.as_ref().map(fs::File::try_clone).transpose()?,
                        )?;
                        if args.mode == Mode::Index {
                            let caps = &server.caps["definitionProvider"];
                            ensure!(caps == true || caps.is_object(), "no definition provider");
                        }
                        Ok(server)
                    })
                })?
            }
            _ => lsp::Server::start(
                cmd,
                root,
                lang,
                deadline,
                lsp::profile(lang, lsp::adapter::Adapter::named("generic"), package),
                client,
            )?,
        };
        // A generated package needs its first build before the shorter per-query deadline.
        #[cfg(feature = "swift-lsp")]
        let server = if prepare_index {
            let mut server = server;
            crate::profiles::policy(lang)
                .sync(&mut |method, params| server.call(method, params))?;
            server
        } else {
            server
        };
        Ok(Self {
            #[cfg(feature = "swift-lsp")]
            swift_buffers: Default::default(),
            semantic_delta: None,
            evidence: None,
            retained: None,
            excluded: Default::default(),
            command_id,
            root: root.to_owned(),
            lang: lang.into(),
            server,
            opened: HashSet::new(),
            edges: HashMap::new(),
            cache_bytes: 0,
            version: 1,
            files: HashMap::new(),
            file_order: Default::default(),
            file_bytes: 0,
            line_blocks: Default::default(),
            test_scopes: HashMap::new(),
        })
    }
    fn batch(&mut self, args: &Args) -> query::Report {
        if args.mode == Mode::Start {
            return query::Report::default();
        }
        let base = args.root.as_deref().unwrap_or(&self.root);
        self.excluded = match codegraph::Exclusions::load(base) {
            Ok(rules) => rules,
            Err(e) => {
                let mut report = query::Report::default();
                report.errors.push(e.to_string());
                return report;
            }
        };
        self.server.request_limit = Some(std::time::Duration::from_secs(args.rpc_timeout));
        let index = if !args.no_index
            && (args.snapshot.is_some() || !crate::profiles::policy(&self.lang).rebase)
            && !args.targets.is_empty()
            && (args.snapshot.is_some()
                || crate::profiles::policy(&self.lang).offline
                || args.targets.iter().any(|t| position(t).is_none()))
        {
            args.root
                .as_deref()
                .filter(|base| self.root.starts_with(base))
                .and_then(|base| {
                    if base == self.root
                        && let Some((generation, index)) = self.retained.take()
                        && Index::generation(base).ok() == Some(generation)
                    {
                        return Some(index);
                    }
                    if codegraph::bridges::requires_index(base, &self.lang) {
                        Index::require(base).ok()
                    } else {
                        Index::current(base).ok()
                    }
                })
        } else {
            None
        };
        self.evidence = args
            .snapshot
            .filter(|(key, _)| {
                args.policy(&self.lang) == analysis::Policy::Dynamic
                    && args.saved(&self.lang)
                    && index
                        .as_ref()
                        .is_some_and(|i| i.semantic_key(&self.lang) == *key)
            })
            .map(|_| Default::default());
        let mut report = query::Report::default();
        for target in &args.targets {
            let mut per_target = query::Report::default();
            if let Err(e) = self.query(target, args, &mut per_target, index.as_ref()) {
                logging::error("lsp_query", &e);
                report.errors.push(format!("{target}: {e:#}"));
            }
            report.merge(per_target, Path::new(""));
        }
        if let Some(evidence) = self.evidence.take()
            && report.errors.is_empty()
            && report.omitted == 0
            && let Some(i) = &index
            && let Err(e) = evidence.commit(self, args, i)
        {
            logging::error("dynamic_graph", &e);
        }
        // Even a successful SourceKit response has unverified workspace coverage.
        if crate::profiles::policy(&self.lang).rebase && args.mode != Mode::Def {
            for target in &args.targets {
                if !report
                    .errors
                    .iter()
                    .any(|e| e.starts_with(&format!("{target}: ")))
                {
                    report.errors.push(format!(
                        "{target}: Swift index coverage unverified; results may be incomplete"
                    ));
                }
            }
        }
        if let Some(index) = index
            && args.root.as_deref() == Some(self.root.as_path())
            && index.retainable()
        {
            self.retained = Some((index.publication(), index));
        }
        report.limit(args.batch_limit());
        report.capture(self, args);
        if let Err(e) = self.trim_files(0) {
            report.errors.push(e.to_string());
        }
        report
    }
}
// Limit simultaneous LSP startups even for position queries spanning many roots.
// Join in input order to keep results and budget allocation deterministic.
fn parallel<T: Sync, U: Send>(jobs: &[T], work: impl Fn(&T) -> Result<U> + Sync) -> Vec<Result<U>> {
    let mut output = Vec::new();
    let inherit = codegraph::native::inherit();
    for batch in jobs.chunks(3) {
        if let [job] = batch {
            output.push(work(job));
            continue;
        }
        std::thread::scope(|scope| {
            let handles: Vec<_> = batch
                .iter()
                .map(|job| {
                    scope.spawn(|| {
                        let _providers = inherit();
                        work(job)
                    })
                })
                .collect();
            for handle in handles {
                output.push(
                    handle
                        .join()
                        .unwrap_or_else(|_| Err(anyhow::anyhow!("workspace worker panicked"))),
                );
            }
        });
    }
    output
}
fn warm(base: &Path, args: &Args) -> Result<bool> {
    let roots = workspace::for_start(base, args)?;
    ensure!(
        !args.no_index || roots.iter().all(|(_, lang)| args.live(lang)),
        "Analysis mode conflicts with start --no-index"
    );
    let mut request = args.clone();
    request.root = Some(base.to_owned());
    request.parent_workspace = roots.iter().any(|(root, _)| !root.starts_with(base));
    // Subscribe before the first file exists. Only discovered roots start servers.
    let mut languages: std::collections::BTreeSet<_> =
        roots.iter().map(|(_, lang)| lang.clone()).collect();
    if languages.is_empty() {
        if let Some(lang) = &args.lang {
            languages.insert(lang.clone());
        } else {
            languages.extend(analysis::LANGUAGES.map(str::to_owned));
        }
    }
    let idle = languages
        .iter()
        .map(|lang| args.server_idle(lang))
        .max()
        .context("no workspace")?;
    ensure!(idle > 0, "start requires a nonzero idle timeout");
    if !args.no_index {
        #[cfg(feature = "swift-lsp")]
        swift::prepare_state(base, &roots)?;
        return session::shared::start(base, &request, &roots, languages, idle);
    }
    let results = parallel(&roots, |(root, lang)| {
        let start = Instant::now();
        let cmd = Config::load(base, args.config.as_deref())?.command(lang, root)?;
        let lease = session::prewarm(root, lang, &cmd, &request, args.server_idle(lang))?;
        args.elapsed(&format!("{lang}_warm"), start);
        Ok(lease)
    });
    let mut rows = Vec::new();
    let mut ok = true;
    for ((root, lang), result) in roots.iter().zip(&results) {
        let idle = args.server_idle(lang);
        let mut row = json!({"root":root,"lang":lang,"idle":idle});
        match result {
            Ok(_) => {
                let state = if args.detach { "requested" } else { "ready" };
                row[state] = json!(true);
                if args.events {
                    args.progress("server.ready", "", json!({"language":lang,"idle":idle}));
                } else if !args.json {
                    println!("{state} {lang} {} idle={idle}s", root.display());
                }
            }
            Err(e) if roots.len() == 1 => {
                args.progress(
                    "server.failed",
                    &format!("Language server unavailable ({lang})"),
                    json!({"language":lang}),
                );
                bail!("{e:#}")
            }
            Err(e) => {
                logging::error("warmup", e);
                if args.events {
                    args.progress(
                        "server.failed",
                        "",
                        json!({"language":lang,"error":format!("{e:#}")}),
                    );
                }
                ok = false;
                row["error"] = json!(format!("{e:#}"));
                if !args.json {
                    eprintln!("{lang} {}: {e:#}", root.display());
                }
            }
        }
        rows.push(row);
    }
    if args.json {
        if let [row] = rows.as_slice() {
            println!("{row}");
        } else {
            println!("{}", json!(rows));
        }
    }
    Ok(ok)
}
fn query_group(
    base: &Path,
    args: &Args,
    ws: &workspace::Workspace,
    targets: &[String],
    indexed: bool,
    deferred: bool,
) -> Result<query::Report> {
    let (root, lang) = ws;
    ensure!(args.live(lang), "live lookup disabled for {lang}");
    let start = Instant::now();
    let cmd = Config::load(base, args.config.as_deref())?.command(lang, root)?;
    let mut request = args.clone();
    request.root = Some(base.to_owned());
    let unique = targets.iter().collect::<HashSet<_>>().len() == targets.len();
    let trees = if indexed && unique {
        query::confirmed::Trees::open(base, ws, args, &cmd, targets)
    } else {
        None
    };
    let mut hits = Vec::new();
    request.targets.clear();
    for target in targets {
        if let Some(tree) = trees.as_ref().and_then(|t| t.read(target)) {
            hits.push(tree);
        } else {
            request.targets.push(target.clone());
        }
    }
    if args.timings {
        eprintln!(
            "codegraph lang={lang} cached_trees={} live_targets={}",
            hits.len(),
            request.targets.len()
        );
    }
    let mut result = query::Report::default();
    if !request.targets.is_empty() {
        if deferred && !codegraph::bridges::requires_index(base, &ws.1) {
            drop(Index::automatic(base));
        }
        request.snapshot = query::semantic::dynamic::snapshot(base, ws, args);
        let configured = args.server_idle(lang);
        if args.idle_timeout.contains_key(lang) || (!args.no_index && workspace::marker(root, lang))
        {
            request.idle = Some(configured);
        }
        let idle = request.idle.unwrap_or_else(|| {
            if session::running_for(root, lang, &cmd, configured) {
                configured
            } else {
                0
            }
        });
        let live = if args.idle != Some(0)
            && let Some(answer) = session::shared::query(root, lang, &cmd, &request)
        {
            answer
        } else if idle == 0 {
            session::once(root, lang, &cmd, &request)
        } else {
            session::request(root, lang, &cmd, &request, idle)
        }?;
        if let Some(store) = trees {
            store.publish(base, root, &cmd, &request.targets, &live);
        }
        result = live;
    }
    if !hits.is_empty() {
        for tree in hits {
            result.merge(tree, Path::new(""));
        }
        result.order_by_targets(targets);
    }
    args.elapsed(&format!("{lang}_group"), start);
    Ok(result)
}
fn run(args: &mut Args, default_rows: bool) -> Result<bool> {
    ensure!(
        !args.events || matches!(args.mode, Mode::Start | Mode::Index),
        "--events requires index or start"
    );
    match args.mode {
        Mode::Init => args.progress("init.started", "Initialization started", json!({})),
        Mode::Index if !args.status => args.progress(
            "index.started",
            if args.syntax_only {
                "Indexing started (syntax only)"
            } else {
                "Indexing started (language servers as needed)"
            },
            json!({"syntax_only":args.syntax_only}),
        ),
        Mode::Start => args.progress(
            "start.started",
            if args.no_index {
                "Starting language servers"
            } else {
                "Starting indexing and language servers"
            },
            json!({}),
        ),
        _ => {}
    }
    let base = args
        .root
        .as_deref()
        .unwrap_or(Path::new("."))
        .canonicalize()
        .map_err(anyhow::Error::from)
        .inspect_err(|e| logging::error("workspace", e))?;
    ensure!(
        !args.full || args.mode == Mode::Doctor,
        "--full requires doctor"
    );
    let scratch = if args.mode == Mode::Doctor && doctor::is_global(&base, args)? {
        Some(
            tempfile::Builder::new()
                .prefix("codegraph-doctor-")
                .tempdir()?,
        )
    } else {
        None
    };
    let base = match &scratch {
        Some(tmp) => tmp.path().canonicalize()?,
        None => base,
    };
    args.operation = logging::new_operation();
    ensure!(
        !args.check || args.mode == Mode::Doctor,
        "--check requires doctor"
    );
    ensure!(
        args.since.is_none() || (args.mode == Mode::Impact && args.targets.is_empty()),
        "--since requires impact without explicit targets"
    );
    ensure!(
        args.mode != Mode::Explain
            || (!args.no_index
                && args.targets.len() == 1
                && position(&args.targets[0]).is_some_and(|(_, l, c)| l > 0 && c > 0)),
        "explain requires one indexed FILE:LINE:COLUMN position"
    );
    let options = if args.safe || matches!(args.mode, Mode::Stop | Mode::Status) {
        settings::Options::default()
    } else if args.mode == Mode::Doctor {
        if scratch.is_none() {
            logging::configure(&base, args.config.as_deref(), args.operation);
        }
        settings::options(&base, args.config.as_deref())?
    } else {
        logging::configure(&base, args.config.as_deref(), args.operation);
        settings::startup_options(&base, args.config.as_deref())?
    };
    args.policies = if args.no_index && !options.dynamic_fallback.values().any(|v| *v) {
        options.policies.clone()
    } else if matches!(
        args.mode,
        Mode::Explain | Mode::Def | Mode::Refs | Mode::Callers | Mode::Callees | Mode::Impact
    ) || args.status
    {
        session::shared::query_policies(&base, &options)?
    } else {
        options.policies.clone()
    };
    // A server-only request cannot fall back to an index. Keep per-server
    // diagnostics when the user explicitly enabled and configured that server.
    if args.no_index {
        for lang in &options.unavailable {
            args.policies.insert(lang.clone(), options.configured[lang]);
        }
    }
    for lang in analysis::LANGUAGES {
        if !profiles::compiled(lang) && args.policy(lang) != analysis::Policy::Native {
            args.policies.insert(lang.into(), analysis::Policy::Syntax);
        }
    }
    if let Some(bin) = &args.rust_native {
        ensure!(
            cfg!(feature = "rust-native")
                && codegraph_languages::provider("rust").is_some_and(|p| p.native)
                && bin.is_absolute()
                && matches!(
                    args.mode,
                    Mode::Index | Mode::Callees | Mode::Callers | Mode::Impact
                )
                && args.lang.as_deref().is_none_or(|l| l == "rust"),
            "Native requires an absolute executable path and index, callees, callers or impact"
        );
        args.policies
            .insert("rust".into(), analysis::Policy::Indexed);
    }
    if args.syntax_only {
        args.policies
            .values_mut()
            .for_each(|m| *m = analysis::Policy::Syntax);
    }
    if matches!(args.mode, Mode::Init | Mode::Index | Mode::Start)
        && !args.syntax_only
        && !args.status
    {
        doctor::warn(&base, args, &options);
    } else if args.mode != Mode::Doctor {
        for lang in &options.unavailable {
            if native::requested(&options, lang) && !args.syntax_only {
                eprintln!(
                    "{lang} Native unavailable. Install codegraph-native-{lang}. Using syntax."
                );
            }
        }
    }
    ensure!(
        !args.fetch_deps || args.mode == Mode::Index,
        "--fetch-deps requires index"
    );
    let _native = native::scope(&base, args, &options);
    ensure!(
        !args.fetch_deps || codegraph::native::enabled(&base),
        "--fetch-deps requires an available Native provider"
    );
    args.adapters.clone_from(&options.adapters);
    args.idle_timeout.clone_from(&options.idle_timeout);
    args.hook_minutes = options.hook_timeout_minutes.unwrap_or(30);
    if args.live("rust")
        && !matches!(
            args.mode,
            Mode::Start
                | Mode::Stop
                | Mode::Status
                | Mode::Index
                | Mode::Init
                | Mode::Doctor
                | Mode::Skill
        )
    {
        session::shared::touch(&base);
    }
    if options.agent
        && !args.no_agent
        && !args.json
        && args.context == 0
        && !args.enrich
        && matches!(
            args.mode,
            Mode::Impact | Mode::Callers | Mode::Callees | Mode::Explain
        )
    {
        args.agent = true;
        args.compact = true;
        args.max_tokens.get_or_insert(2000);
    }
    args.expand_batch = default_rows && args.compact && args.max_tokens.is_some();
    let mut entry = journal::Entry::begin(&base, args, &options);
    let result = execute(args, base, entry.as_mut(), scratch.is_some());
    if let Some(entry) = entry {
        let _ = entry
            .finish(&result)
            .inspect_err(|e| logging::error("journal", e));
    }
    result.inspect_err(|e| {
        logging::error(
            match args.mode {
                Mode::Start => "start",
                Mode::Stop => "stop",
                Mode::Status => "status",
                Mode::Init => "init",
                Mode::Doctor => "doctor",
                Mode::Skill => "skill",
                Mode::Index => "index",
                Mode::Ipc => "ipc",
                Mode::Relations => "relations",
                Mode::Impact => "impact",
                Mode::Def => "definition",
                Mode::Explain => "explain",
                Mode::Refs => "references",
                Mode::Callers => "callers",
                Mode::Callees => "callees",
            },
            e,
        )
    })
}
fn execute(
    args: &Args,
    base: PathBuf,
    mut entry: Option<&mut journal::Entry>,
    global: bool,
) -> Result<bool> {
    ensure!(
        !args.status || args.mode == Mode::Index,
        "--status requires index"
    );
    ensure!(
        !args.syntax_only || args.mode == Mode::Index,
        "--syntax-only requires index"
    );
    ensure!(
        !args.foreground || args.mode == Mode::Start,
        "--foreground requires start"
    );
    ensure!(
        !args.all || matches!(args.mode, Mode::Stop | Mode::Doctor),
        "--all requires stop or doctor"
    );
    if args.safe {
        ensure!(
            matches!(
                args.mode,
                Mode::Impact | Mode::Callers | Mode::Callees | Mode::Relations | Mode::Ipc
            ) && args.targets.iter().all(|t| position(t).is_none()),
            "--safe supports only named static queries, relations and ipc"
        );
    }
    if matches!(args.mode, Mode::Status | Mode::Stop) {
        ensure!(
            args.targets.is_empty() && (!args.detach || args.mode == Mode::Stop),
            "invalid session options"
        );
        return session::shared::control(&base, args);
    }
    ensure!(
        !args.index_only || args.mode == Mode::Init,
        "--index-only requires init"
    );
    ensure!(
        !args.enrich || args.mode == Mode::Start,
        "--enrich requires start"
    );
    ensure!(
        !args.agent
            || matches!(
                args.mode,
                Mode::Impact | Mode::Callers | Mode::Callees | Mode::Explain
            ),
        "--agent requires impact, callers, callees or explain"
    );
    ensure!(
        !args.effects
            || (args.mode == Mode::Impact && args.targets.iter().all(|t| position(t).is_none())),
        "--effects requires named impact targets"
    );
    ensure!(
        !args.no_skill || args.mode == Mode::Init,
        "--no-skill requires init"
    );
    if args.mode == Mode::Doctor {
        return doctor::run(&base, args, global);
    }
    if args.mode == Mode::Skill {
        return skill::run(&base, args);
    }
    if matches!(args.mode, Mode::Index | Mode::Init) {
        ensure!(
            args.targets.is_empty() && !args.no_index,
            "index and init require indexing and take no targets"
        );
        if args.mode == Mode::Index && args.status {
            return query::semantic::status(&base, args);
        }
        if args.mode == Mode::Index {
            ensure!(
                !args.detach && !args.json,
                "use index --status --json or index --events"
            );
            indexer::run(&base, args)?;
            return Ok(true);
        }
        args.progress(
            "init.settings",
            "Preparing project storage and settings",
            json!({}),
        );
        {
            let _transition = session::shared::gate(&base)?;
            settings::initialize(&base)?;
        }
        if !args.no_skill {
            args.progress("init.skill", "Installing project skill", json!({}));
            let status = skill::install(&base, false)
                .context("install project skill (use init --no-skill to skip)")?;
            let message = match status {
                "modified" => "Kept locally modified project skill",
                "external" => "Kept externally managed project skill",
                _ => "Project skill ready",
            };
            args.progress("init.skill.completed", message, json!({}));
        }
        args.progress("init.index", "Building source index", json!({}));
        if codegraph::native::enabled(&base) {
            Index::refresh_with_output(&base, false)?;
        } else {
            Index::require(&base)?;
        }
        let ready = if args.index_only {
            if args.json {
                println!("{}", json!({"ready":true,"root":base}));
            } else {
                println!("ready {}", base.display());
            }
            true
        } else {
            args.progress("init.servers", "Starting language servers", json!({}));
            let mut start = args.clone();
            start.mode = Mode::Start;
            warm(&base, &start)?
        };
        args.progress(
            "init.finished",
            if ready {
                "Initialization complete"
            } else {
                "Initialization incomplete"
            },
            json!({}),
        );
        return Ok(ready);
    }
    if args.mode == Mode::Start {
        ensure!(
            args.targets.is_empty() || (args.enrich && args.targets.len() <= 8),
            "start takes --lang and --root, not symbols"
        );
        return warm(&base, args);
    }
    ensure!(!args.detach, "--detach requires start");
    if let Some(rev) = &args.since {
        return query::since(&base, rev, args)?.print(args, entry);
    }
    if args.mode == Mode::Explain {
        return query::explain(&base, args)?.print(args, entry);
    }
    if args.mode == Mode::Relations {
        ensure!(!args.no_index, "relations requires the index");
        return query::relations(&base, args)?.print(args, entry);
    }
    if args.mode == Mode::Ipc {
        ensure!(!args.no_index, "ipc requires the local index");
        return query::ipc(&base, args)?.print(args, entry);
    }
    let mut groups = std::collections::BTreeMap::<workspace::Workspace, Vec<String>>::new();
    let mut report = query::Report::default();
    let mut effects = query::Report::default();
    let snapshot_only = args
        .lang
        .as_deref()
        .is_some_and(|l| profiles::policy(l).rebase)
        || args.targets.iter().all(|t| {
            position(t)
                .is_some_and(|(p, _, _)| language(p).is_some_and(|l| profiles::policy(l).rebase))
        });
    let clock = Instant::now();
    // Positions need no graph for routing. Verify saved answers using their own
    // workspace revision before opening the potentially large source index.
    let deferred = !args.needs_snapshot()
        && !query::semantic::available(&base, args)
        && !args.no_index
        && !snapshot_only
        && matches!(args.mode, Mode::Callers | Mode::Callees | Mode::Impact)
        && args.targets.iter().all(|s| position(s).is_some())
        && Index::generation(&base).is_ok();
    let mut index = if deferred {
        None
    } else if args.safe {
        Some(Index::isolated(&base)?)
    } else if args.mode == Mode::Def
        && !args.no_index
        && !args.effects
        && args
            .policies
            .values()
            .all(|m| *m == analysis::Policy::Syntax)
        && args
            .targets
            .iter()
            .all(|t| !t.contains('.') && position(t).is_none())
    {
        // A bare definition lookup must not wait on a background writer.
        Some(match Index::automatic(&base) {
            Some(i) => i,
            None => Index::configured(&base)?,
        })
    } else if args.effects || args.needs_snapshot() {
        Some(Index::require(&base)?)
    } else if !args.no_index && (!snapshot_only || Index::generation(&base).is_ok()) {
        if args
            .targets
            .iter()
            .any(|t| t.contains('.') && position(t).is_none())
            || (matches!(args.mode, Mode::Callers | Mode::Callees | Mode::Impact)
                && args.targets.iter().any(|t| position(t).is_none())
                && Index::generation(&base).is_ok())
        {
            // Route named graph queries against the refreshed snapshot. Otherwise
            // a live server can fail before the background index is published.
            Index::require(&base)
                .inspect_err(|e| logging::error("index", e))
                .ok()
        } else {
            Index::automatic(&base)
        }
    } else {
        None
    };
    #[cfg(feature = "rust-native")]
    if let (Some(bin), Some(index)) = (&args.rust_native, index.as_mut()) {
        query::semantic::native::apply(&base, index, bin);
    }
    if let Some(i) = &index {
        report.coverage(i, args);
    }
    let mut layers = HashMap::new();
    if let Some(e) = entry.as_deref_mut() {
        e.phase("index_us", clock);
        e.data["index"] = json!(if args.safe {
            "memory"
        } else if args.no_index {
            "disabled"
        } else if deferred {
            "deferred"
        } else if index.is_some() {
            "loaded"
        } else {
            "unavailable"
        });
    }
    args.elapsed("index", clock);
    let clock = Instant::now();
    let mut targets = Vec::new();
    let mut seen = HashSet::new();
    for requested in &args.targets {
        if !seen.insert(requested.as_str()) {
            continue;
        }
        if let Some(i) = &index
            && let Some(dispatch) = query::variant(i, args, requested)
        {
            report.merge(dispatch, Path::new(""));
            continue;
        }
        let corrected = index
            .as_ref()
            .and_then(|i| workspace::method_owner(i, args, requested));
        if let Some(name) = &corrected {
            report.corrections.insert(requested.clone(), name.clone());
        }
        targets.push(corrected.unwrap_or_else(|| requested.clone()));
    }
    // Only fold a bare name when the graph proves a unique qualified match.
    let mut aliases = HashMap::new();
    if args.compact
        && matches!(args.mode, Mode::Impact | Mode::Callers | Mode::Callees)
        && targets.len() > 1
        && targets.iter().any(|t| t.contains('.'))
        && let Some(graph) = index.as_ref().and_then(|i| i.graph().ok())
    {
        let methods = workspace::batch_methods(graph, args, &targets);
        for target in &mut targets {
            if let Some(method) = methods.get(target) {
                report.corrections.insert(target.clone(), method.clone());
                *target = method.clone();
            }
        }
        let names: HashSet<_> = targets.iter().collect();
        for (id, f) in graph.definitions().filter(|(_, f)| names.contains(&f.name)) {
            let qualified = (!graph.files[id.0].incomplete && !f.test && !f.owner.is_empty())
                .then(|| names.get(&f.label()).copied())
                .flatten();
            aliases
                .entry(f.name.clone())
                .and_modify(|entry| *entry = None)
                .or_insert(qualified);
        }
    }
    let mut tried_hints = false;
    let mut routed = HashSet::new();
    for target in &targets {
        let target = aliases.get(target).copied().flatten().unwrap_or(target);
        if !routed.insert(target) {
            continue;
        }
        match workspace::choose(&base, target, args, index.as_ref()) {
            Ok(ws) => {
                if args.no_index && !args.live(&ws.1) {
                    report.errors.push(format!(
                        "{target}: --no-index conflicts with the analysis mode"
                    ));
                    continue;
                }
                if args.policy(&ws.1) != analysis::Policy::Legacy
                    && args.needs_snapshot()
                    && let Some(i) = &index
                    && report.ambiguous(i, &base, &ws, target, args)?
                {
                    continue;
                }
                if args.saved(&ws.1)
                    && let Some(i) = index.as_mut()
                {
                    layers
                        .entry(ws.clone())
                        .or_insert_with(|| query::semantic::load(i, &base, &ws, args));
                }
                if args.effects
                    && let Some(i) = &index
                {
                    let mut local = query::Report::default();
                    local.effects(i.graph()?, &base, &ws, target, args);
                    effects.merge(local, Path::new(""));
                }
                if let Some(Some(layer)) = layers.get(&ws)
                    && let Some(i) = index.as_ref()
                    && layer.applicable(i, &base, target, args)
                {
                    if (crate::profiles::policy(&ws.1).rebase && args.live(&ws.1)
                        || args.policy(&ws.1) == analysis::Policy::Dynamic)
                        && !layer.covers(i, &base, target)
                    {
                        groups.entry(ws).or_default().push(target.clone());
                        continue;
                    }
                    let local = layer.answer(i, &base, &ws, target, args)?;
                    report.merge(local, Path::new(""));
                    continue;
                }
                if args.policy(&ws.1) != analysis::Policy::Legacy
                    && args.needs_snapshot()
                    && let Some(i) = &index
                    && let Some(local) =
                        query::semantic::static_lookup(i, &base, &ws, target, args)?
                {
                    report.merge(local, Path::new(""));
                    continue;
                }
                if let Some(local) = index.as_ref().and_then(|i| {
                    session::shared::cached(i, &base, &ws, args)
                        .or_else(|| query::indexed(i, &base, &ws, target, args, None))
                }) {
                    report.merge(local, Path::new(""));
                } else {
                    if !args.live(&ws.1) {
                        if let Some(i) = &index {
                            report.recover(i, &base, &ws, target, args);
                            report.suggest(i, args, target);
                        }
                        report.errors.push(format!(
                            "{target}: static analysis incomplete, LSP disabled"
                        ));
                        continue;
                    }
                    groups.entry(ws).or_default().push(target.clone())
                }
            }
            Err(e) => {
                logging::error("routing", &e);
                if let Some(conflict) = e.downcast_ref::<workspace::Ambiguous>()
                    && !conflict.0.is_empty()
                {
                    report
                        .suggestions
                        .insert(target.clone(), conflict.0.clone());
                } else {
                    // A cold, unqualified lookup can miss while automatic indexing runs.
                    if args.agent
                        && !tried_hints
                        && index.is_none()
                        && !args.no_index
                        && !snapshot_only
                        && !args.safe
                        && !target.contains('.')
                        && position(target).is_none()
                        && args.lang.is_none()
                    {
                        tried_hints = true;
                        index = Index::for_hints(&base);
                    }
                    if let Some(i) = &index {
                        report.suggest(i, args, target);
                    }
                }
                report.errors.push(format!("{target}: {e:#}"));
            }
        }
    }

    // LSP startup can take seconds. Revalidate in the executing process before resolution.
    let indexed = index.is_some() || deferred;
    drop(index);
    if let Some(e) = entry.as_deref_mut() {
        e.phase("route_us", clock);
        e.data["live_groups"] = json!(groups.len());
        e.data["semantic_layers"] = json!(layers.values().flatten().count());
    }
    args.elapsed("route_graph", clock);
    let groups: Vec<_> = groups.into_iter().collect();
    let results = parallel(&groups, |(ws, targets)| {
        query_group(&base, args, ws, targets, indexed, deferred)
    });
    for ((ws, targets), result) in groups.into_iter().zip(results) {
        let (root, lang) = &ws;
        let failed = match &result {
            Ok(r) => targets
                .iter()
                .filter(|t| r.errors.iter().any(|e| e.starts_with(&format!("{t}: "))))
                .collect::<Vec<_>>(),
            Err(_) => targets.iter().collect(),
        };
        let error = match result {
            Ok(r) => {
                report.merge(r, root.strip_prefix(&base).unwrap_or(Path::new("")));
                None
            }
            Err(e) => Some(e),
        };
        let mut recovered = false;
        if !args.no_index
            && !failed.is_empty()
            && let Ok(i) = Index::current(&base)
        {
            for target in failed {
                // A failed live lookup can still return locally verified references.
                if matches!(args.mode, Mode::Refs | Mode::Def) {
                    let mut syntax = args.clone();
                    syntax
                        .policies
                        .insert(lang.clone(), analysis::Policy::Syntax);
                    if let Some(local) =
                        query::semantic::static_lookup(&i, &base, &ws, target, &syntax)?
                    {
                        report.merge(local, Path::new(""));
                        recovered = true;
                        continue;
                    }
                }
                report.suggest(&i, args, target);
                if report.recover(&i, &base, &ws, target, args) {
                    report.errors.push(format!(
                        "{target}: incomplete, showing available static and LSP evidence"
                    ));
                    recovered = true;
                }
            }
        }
        if let Some(e) = error {
            if !recovered
                && report.suggestions.is_empty()
                && report.errors.is_empty()
                && args.targets.len() == 1
            {
                return Err(e);
            }
            logging::error("query_group", &e);
            report.errors.push(format!("{lang}: {e:#}"));
        }
    }
    let clock = Instant::now();
    report.merge(effects, Path::new(""));
    if args.compact {
        // Graph, live and effect batches may finish in different orders.
        let order: Vec<_> = args
            .targets
            .iter()
            .map(|t| {
                report
                    .corrections
                    .get(t)
                    .or_else(|| aliases.get(t).copied().flatten())
                    .unwrap_or(t)
                    .clone()
            })
            .collect();
        report.order_by_targets(&order);
    }
    if let Some(e) = entry.as_deref_mut() {
        // Capture traversal boundaries before result and token budgets trim rows.
        e.data["depth_limit_reached"] = json!(report.depth_limit_reached());
    }
    report.limit_query(args);
    if args.agent {
        report.evidence(&base, args)?;
    }
    report.capture_index(&base, args)?;
    if let Some(e) = entry.as_deref_mut() {
        e.phase("evidence_us", clock);
    }
    let status = report.print(args, entry);
    args.elapsed("output", clock);
    status
}
const SHORT_HELP: &str = "cg defaults to --compact --max-tokens 2000 for impact, callers, callees, refs and explain in text mode. Use codegraph for regular output.";

// Only suggest a syntactically valid retry. Never silently switch out of safe mode.
fn index_retry(name: &str) -> Option<String> {
    use clap::CommandFactory;
    let mut words = std::env::args_os()
        .skip(1)
        .map(|s| s.into_string().ok())
        .collect::<Option<Vec<_>>>()?;
    let flags = words.split(|s| s == "--").next()?;
    if !flags
        .iter()
        .any(|s| matches!(s.as_str(), "--effects" | "--safe"))
    {
        return None;
    }
    let pos = flags.iter().position(|s| s == "--no-index")?;
    words.remove(pos);
    Args::command()
        .no_binary_name(true)
        .try_get_matches_from(&words)
        .ok()?;
    let mut retry = name.to_owned();
    for word in words {
        if word.chars().any(char::is_control) {
            return None;
        }
        retry.push(' ');
        if !word.is_empty()
            && word
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_./:=".contains(&b))
        {
            retry.push_str(&word);
        } else {
            retry.push_str(&format!("'{}'", word.replace('\'', "'\\''")));
        }
    }
    Some(retry)
}

pub fn run_cli() -> std::process::ExitCode {
    let short = std::env::args_os()
        .next()
        .is_some_and(|s| Path::new(&s).file_name().is_some_and(|n| n == "cg"));
    let name = if short { "cg" } else { "codegraph" };
    let _ = codegraph::source::WARNING
        .set(|| logging::error("source_skipped", &anyhow::anyhow!("incomplete coverage")));
    if std::env::args_os()
        .nth(1)
        .is_some_and(|s| s == "--project-worker")
    {
        if let Err(e) = session::shared::serve() {
            logging::error("project_worker", &e);
            return 1.into();
        }
        return 0.into();
    }
    if std::env::args_os()
        .nth(1)
        .is_some_and(|s| s == "--session-worker")
    {
        if let Err(e) = session::serve() {
            logging::error("worker", &e);
            println!("{e:#}");
            return 1.into();
        }
        return 0.into();
    }
    if std::env::args_os().nth(1).is_some_and(|s| s == "dev") {
        return dev::run();
    }
    if std::env::args_os().len() == 1 {
        println!(
            "Codegraph {}  ·  {name} COMMAND [TARGETS] [OPTIONS]",
            codegraph_cli::VERSION
        );
        if short {
            println!("{SHORT_HELP}");
        }
        for mode in Mode::value_variants() {
            if let Some(v) = mode.to_possible_value() {
                println!(
                    "  {:12} {}",
                    v.get_name(),
                    v.get_help().map_or_else(String::new, ToString::to_string)
                );
            }
        }
        println!(
            "Options  --root DIR  --lang LANG  --depth N  --compact  --json\nMore     -h, --help for all options\nVersion  -V, -v, --version"
        );
        return 0.into();
    }
    use clap::{CommandFactory, FromArgMatches};
    let command = || {
        let cmd = Args::command().bin_name(name);
        if short {
            cmd.after_help(SHORT_HELP)
        } else {
            cmd
        }
    };
    if std::env::args_os().nth(1).is_some_and(|a| a == "-h") {
        if command().print_long_help().is_err() {
            return 1.into();
        }
        return 0.into();
    }
    let mut matches = command().try_get_matches().unwrap_or_else(|err| {
        if err.kind() == clap::error::ErrorKind::ArgumentConflict
            && let Some(retry) = index_retry(name)
        {
            let _ = err.print();
            eprintln!("Try: {retry}");
            eprintln!("--effects needs an index. --safe builds one in memory without LSP or the saved graph.");
            std::process::exit(2);
        }
        err.exit()
    });
    let default_rows =
        matches.value_source("max_results") == Some(clap::parser::ValueSource::DefaultValue);
    let mut args = Args::from_arg_matches_mut(&mut matches).unwrap_or_else(|e| e.exit());
    let compact_default = short
        && !args.json
        && matches!(
            args.mode,
            Mode::Impact | Mode::Callers | Mode::Callees | Mode::Refs | Mode::Explain
        );
    if args.agent || compact_default {
        args.compact = true;
        args.max_tokens.get_or_insert(2000);
    }
    if args.focus.is_some() && args.context == 0 && !args.agent {
        args.context = 1;
    }
    if !matches!(
        args.mode,
        Mode::Start
            | Mode::Stop
            | Mode::Status
            | Mode::Init
            | Mode::Index
            | Mode::Skill
            | Mode::Doctor
            | Mode::Ipc
            | Mode::Relations
    ) && args.targets.is_empty()
        && args.since.is_none()
    {
        command()
            .error(
                clap::error::ErrorKind::MissingRequiredArgument,
                "specify at least one target",
            )
            .exit();
    }
    let start = Instant::now();
    let result = run(&mut args, default_rows);
    args.elapsed("total", start);
    match result {
        Ok(true) => std::process::ExitCode::SUCCESS,
        Ok(false) => 2.into(),
        Err(e) => {
            if args.events {
                args.progress(
                    "command.failed",
                    "Command failed",
                    json!({"error":format!("{e:#}")}),
                );
            }
            if args.json {
                let error = json!({"error":format!("{e:#}")}).to_string();
                if args
                    .max_tokens
                    .is_some_and(|n| error.len() >= 3 * n as usize)
                {
                    println!(
                        "{}",
                        json!({"error":"startup failure; increase --max-tokens"})
                    )
                } else {
                    println!("{error}")
                }
            } else if args.mode == Mode::Doctor && !args.full {
                let message = format!("{e:#}");
                let line = message.lines().next().unwrap_or("diagnostic failed");
                if message.len() > line.len() || line.chars().count() > 160 {
                    eprintln!(
                        "{}… (use --full)",
                        line.chars().take(160).collect::<String>()
                    );
                } else {
                    eprintln!("{line}");
                }
            } else {
                eprintln!("{e:#}")
            }
            1.into()
        }
    }
}

trait LegacyLanguage {
    fn legacy_receiver_language(&self) -> Option<&'static str>;
}
impl LegacyLanguage for codegraph::graph::Call {
    fn legacy_receiver_language(&self) -> Option<&'static str> {
        codegraph_languages::PROVIDERS
            .iter()
            .find(|p| (p.legacy_receiver)(&self.receiver))
            .map(|p| p.name)
    }
}
