use codegraph::{Index, language};
mod analysis;
mod callback;
mod dev;
mod doctor;
mod indexer;
mod journal;
mod logging;
mod lsp;
mod progress;
mod query;
mod session;
mod settings;
mod skill;
mod swift;
mod typescript;
mod workspace;
use anyhow::{Context, Result, bail, ensure};
use clap::{Parser, ValueEnum};
use serde::Deserialize;
use serde_json::{Value, json};
use std::fs;
use std::time::Instant;
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
};
use url::Url;

#[derive(Clone, Copy, serde::Serialize, Deserialize, ValueEnum, PartialEq)]
enum Mode {
    /// Create project files, index sources and warm the servers.
    Init,
    /// Check settings, server executables and local index coverage.
    Doctor,
    /// Install or update the bundled project skill (skill install|update).
    Skill,
    /// Build the graph once and exit.
    Index,
    /// Reuse or build the graph, watch changes and warm language servers (alias: watch).
    #[value(alias = "watch")]
    Start,
    /// Release this client. Use --all to stop the entire project session.
    Stop,
    /// Show project clients, language servers and index coverage.
    Status,
    /// List registered Tauri calls, optionally filtered by command or frontend function.
    Ipc,
    /// Inspect configurations, imports, exports and type relationships.
    Relations,
    /// Find definitions.
    Def,
    /// Find references.
    Refs,
    /// Trace incoming calls.
    Callers,
    /// Trace outgoing calls.
    Callees,
    /// Follow callers and report affected tests and bridges.
    Impact,
}
#[derive(Parser, Clone, serde::Serialize, Deserialize)]
#[command(
    version,
    disable_version_flag = true,
    about = "Local code relationships. Use NAME, Owner.name or FILE:LINE:COLUMN (1-based Unicode)."
)]
struct Args {
    /// Show the installed version.
    #[arg(short='V',visible_short_alias='v',long="version",action=clap::ArgAction::Version)]
    #[serde(skip)]
    version: Option<bool>,
    #[arg(skip)]
    #[serde(default)]
    operation: u64,
    #[arg(skip)]
    #[serde(default)]
    policies: analysis::Policies,
    #[arg(skip)]
    #[serde(default)]
    snapshot: Option<(u64, u64)>,
    #[arg(skip)]
    #[serde(default)]
    rust_servers: Vec<lsp::adapter::Adapter>,
    #[arg(skip)]
    #[serde(default)]
    expand_batch: bool,
    #[arg(value_enum)]
    mode: Mode,
    /// Names, qualified names or file positions.
    targets: Vec<String>,
    /// Initialize storage without launching servers (init).
    #[arg(long, conflicts_with = "detach")]
    index_only: bool,
    /// Skip project skill installation during init.
    #[arg(long)]
    #[serde(default)]
    no_skill: bool,
    /// Build only syntax and IPC facts without launching language servers.
    #[arg(long)]
    syntax_only: bool,
    /// Inspect freshness and coverage without building an index (index).
    #[arg(long,conflicts_with_all=["syntax_only","foreground"])]
    status: bool,
    /// Keep the editor client attached until signalled or its parent exits.
    #[arg(long, conflicts_with_all=["detach","no_index"])]
    #[serde(default)]
    foreground: bool,
    /// Release all clients for this project (stop).
    #[arg(long, conflicts_with = "detach")]
    #[serde(default)]
    all: bool,
    #[arg(skip)]
    #[serde(default)]
    hook_minutes: u64,
    #[arg(skip)]
    #[serde(default)]
    idle_timeout: std::collections::BTreeMap<String, u64>,
    #[arg(skip)]
    #[serde(default)]
    parent_workspace: bool,
    /// Stream versioned JSON Lines events for index or foreground start.
    #[arg(long, conflicts_with_all=["json","status","detach"])]
    #[serde(default)]
    events: bool,
    /// Project directory (default is the current directory).
    #[arg(long)]
    root: Option<PathBuf>,
    /// Restrict workspace detection to one language.
    #[arg(long,value_parser=analysis::LANGUAGES)]
    lang: Option<String>,
    /// Maximum call depth.
    #[arg(long,default_value_t=4,value_parser=clap::value_parser!(u64).range(1..=16))]
    depth: u64,
    /// Maximum number of results.
    #[arg(long,default_value_t=60,value_parser=clap::value_parser!(u64).range(1..=2000))]
    max_results: u64,
    /// Source lines before and after each result (0 disables snippets).
    #[arg(long,default_value_t=0,value_parser=clap::value_parser!(u64).range(0..=20))]
    context: u64,
    /// Approximate response cap, one token per three UTF-8 bytes.
    #[arg(long,value_parser=clap::value_parser!(u64).range(32..=1_000_000))]
    max_tokens: Option<u64>,
    /// Language server timeout in seconds.
    #[arg(long,default_value_t=45,value_parser=clap::value_parser!(u64).range(1..=600))]
    timeout: u64,
    /// Individual LSP request deadline after startup, in seconds.
    #[arg(long,default_value_t=5,value_parser=clap::value_parser!(u64).range(1..=600))]
    rpc_timeout: u64,
    /// Time budget per semantic workspace after server startup, in seconds.
    #[arg(long,default_value_t=index_budget(),value_parser=clap::value_parser!(u64).range(1..=86400))]
    #[serde(default = "index_budget")]
    index_timeout: u64,
    /// Idle timeout in seconds. Terminal start keeps watching after server release.
    #[arg(long)]
    idle: Option<u64>,
    /// Print elapsed milliseconds and server reuse to stderr.
    #[arg(long)]
    timings: bool,
    /// Return machine-readable JSON.
    #[arg(long)]
    json: bool,
    /// Include candidate effects in named impact queries.
    #[arg(long, conflicts_with = "no_index")]
    effects: bool,
    /// Compact call trees with syntax-selected evidence and a default 2000-token estimate.
    #[arg(long, conflicts_with_all=["json","context","enrich"])]
    agent: bool,
    /// Ignore the configured agent output default for this request.
    #[arg(long, conflicts_with = "agent")]
    #[serde(default)]
    no_agent: bool,
    /// Group relationships by file and shorten repeated paths (text only).
    #[arg(long, conflicts_with = "json")]
    compact: bool,
    /// Show source excerpts only for this result symbol (defaults to one line around it).
    #[arg(long)]
    focus: Option<String>,
    /// Expand test sites instead of counting them in call trees.
    #[arg(long)]
    tests: bool,
    /// Include possible callback registrations and LSP impact implementations as leaves.
    #[arg(long)]
    include_possible: bool,
    /// Static analysis in memory without Git, server settings, disk caches or servers.
    #[arg(long, conflicts_with_all=["no_index","config","detach","foreground"])]
    safe: bool,
    /// Warm up to eight impact trees during idle time (start only).
    #[arg(long, conflicts_with_all=["no_index","safe","include_possible","context","focus"])]
    enrich: bool,
    /// Skip the local source index and its background refresh.
    #[arg(long)]
    no_index: bool,
    /// Start or release a hook connection (start, init or stop).
    #[arg(long)]
    detach: bool,
    /// Use an explicit trusted server configuration.
    #[arg(long)]
    config: Option<PathBuf>,
}
#[derive(Deserialize, Hash)]
#[serde(deny_unknown_fields)]
struct Config {
    rust: Vec<String>,
    python: Vec<String>,
    #[serde(skip)]
    generic_servers: std::collections::BTreeMap<String, Vec<String>>,
    typescript: Option<Vec<String>>,
    swift: swift::Settings,
    prefer_project_tsc: bool,
    #[serde(default)]
    trusted_projects: Vec<PathBuf>,
}
impl Config {
    fn trusted_tsc(&self, root: &Path) -> bool {
        self.prefer_project_tsc
            && self
                .trusted_projects
                .iter()
                .any(|p| p.is_absolute() && p.canonicalize().is_ok_and(|path| path == root))
    }
    // Identify the server without executing a version probe on offline queries.
    fn identity(&self, lang: &str, root: &Path) -> Option<u64> {
        if lang == "rust" {
            return workspace::command_id(root, &self.rust);
        }
        if lang == "swift" {
            return workspace::command_id(root, &self.swift.server_args(root, false).ok()?);
        }
        if lang == "python" {
            return workspace::command_id(root, &self.python);
        }
        if analysis::GENERIC_SERVERS.contains(&lang) {
            return workspace::command_id(root, self.generic_servers.get(lang)?);
        }
        if let Some(cmd) = &self.typescript {
            return workspace::command_id(root, cmd);
        }
        let binary = self
            .trusted_tsc(root)
            .then(|| typescript::project(root))
            .flatten()
            .or_else(|| {
                typescript::system_path(root)?
                    .into_os_string()
                    .into_string()
                    .ok()
            })?;
        workspace::command_id(root, &[binary, "--lsp".into(), "--stdio".into()])
    }
    fn command(self, lang: &str, root: &Path) -> Result<Vec<String>> {
        match lang {
            "rust" => Ok(self.rust),
            "python" => Ok(self.python),
            l if analysis::GENERIC_SERVERS.contains(&l) => self
                .generic_servers
                .get(l)
                .cloned()
                .context("language server is not configured"),
            "swift" => self.swift.server_args(root, true),
            _ => typescript::command(root, self.trusted_tsc(root), self.typescript),
        }
    }
}
fn index_budget() -> u64 {
    1800
}

fn position(s: &str) -> Option<(&Path, usize, usize)> {
    let (a, c) = s.rsplit_once(':')?;
    let (f, l) = a.rsplit_once(':')?;
    Some((Path::new(f), l.parse().ok()?, c.parse().ok()?))
}
struct Project {
    evidence: Option<query::semantic::dynamic::Evidence>,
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
    test_scopes: HashMap<String, codegraph::RustTestScopes>,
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
        let command_id = workspace::command_id(root, cmd);
        let package = if lang == "swift" {
            swift::Package::prepare(args.root.as_deref().unwrap_or(root), root)
                .inspect_err(|e| logging::error("swift_package", e))?
        } else {
            None
        };
        let prepare_index = package.is_some();
        let deadline = Instant::now() + std::time::Duration::from_secs(args.timeout);
        let mut server = if lang == "rust" {
            let ids = if args.rust_servers.is_empty() {
                &[lsp::adapter::Adapter::RustAnalyzer][..]
            } else {
                &args.rust_servers
            };
            lsp::adapter::connect(args, root, command_id, || {
                lsp::adapter::select(ids, |id| {
                    ensure!(Instant::now() < deadline, "server selection timed out");
                    let server = lsp::Server::start(
                        cmd,
                        root,
                        lang,
                        deadline,
                        *id,
                        client.as_ref().map(fs::File::try_clone).transpose()?,
                        None,
                    )?;
                    if args.mode == Mode::Index {
                        let caps = &server.caps["definitionProvider"];
                        ensure!(caps == true || caps.is_object(), "no definition provider");
                    }
                    Ok(server)
                })
            })?
        } else {
            lsp::Server::start(
                cmd,
                root,
                lang,
                deadline,
                lsp::adapter::Adapter::Generic,
                client,
                package,
            )?
        };
        // A generated package needs its first build before the shorter per-query deadline.
        if prepare_index {
            server.sync_swift_index()?;
        }
        Ok(Self {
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
            && (args.snapshot.is_some() || self.lang != "swift")
            && !args.targets.is_empty()
            && (args.snapshot.is_some()
                || self.lang == "rust"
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
                    if self.lang == "rust" && base.join("src-tauri").is_dir() {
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
        if self.lang == "swift" && args.mode != Mode::Def {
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
    for batch in jobs.chunks(3) {
        if let [job] = batch {
            output.push(work(job));
            continue;
        }
        std::thread::scope(|scope| {
            let handles: Vec<_> = batch.iter().map(|job| scope.spawn(|| work(job))).collect();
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
impl Args {
    // Each symbol keeps its own limit, including in a remote worker.
    fn batch_limit(&self) -> usize {
        let limit = self.max_results as usize;
        if self.expand_batch {
            limit.saturating_mul(self.targets.len()).clamp(limit, 2000)
        } else {
            limit
        }
    }

    fn elapsed(&self, stage: &str, start: Instant) {
        if self.timings {
            eprintln!(
                "codegraph {stage}_ms={:.3}",
                start.elapsed().as_secs_f64() * 1000.0
            );
        }
    }
}
impl Args {
    fn server_idle(&self, lang: &str) -> u64 {
        self.idle
            .or_else(|| self.idle_timeout.get(lang).copied())
            .unwrap_or(match lang {
                "rust" => 1800,
                "typescript" | "swift" | "dart" => 300,
                _ => 30,
            })
    }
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
    let idle = roots
        .iter()
        .map(|(_, lang)| args.server_idle(lang))
        .max()
        .context("no workspace")?;
    ensure!(idle > 0, "start requires a nonzero idle timeout");
    if !args.no_index {
        swift::prepare_state(base, &roots)?;
        return session::shared::start(base, &request, &roots, idle);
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
        if deferred && (ws.1 != "rust" || !base.join("src-tauri").is_dir()) {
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
    args.operation = logging::new_operation();
    let options = if args.safe || matches!(args.mode, Mode::Stop | Mode::Status) {
        settings::Options::default()
    } else {
        logging::configure(&base, args.config.as_deref(), args.operation);
        settings::startup_options(&base, args.config.as_deref())?
    };
    args.policies = if args.no_index && !options.dynamic_fallback.values().any(|v| *v) {
        options.policies.clone()
    } else if matches!(
        args.mode,
        Mode::Def | Mode::Refs | Mode::Callers | Mode::Callees | Mode::Impact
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
    args.rust_servers = options
        .rust_servers
        .clone()
        .unwrap_or_else(|| vec![lsp::adapter::Adapter::RustAnalyzer]);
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
        && matches!(args.mode, Mode::Impact | Mode::Callers | Mode::Callees)
    {
        args.agent = true;
        args.compact = true;
        args.max_tokens.get_or_insert(2000);
    }
    args.expand_batch = default_rows && args.compact && args.max_tokens.is_some();
    let mut entry = journal::Entry::begin(&base, args, &options);
    let result = execute(args, base, entry.as_mut());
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
                Mode::Refs => "references",
                Mode::Callers => "callers",
                Mode::Callees => "callees",
            },
            e,
        )
    })
}
fn execute(args: &Args, base: PathBuf, mut entry: Option<&mut journal::Entry>) -> Result<bool> {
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
    ensure!(!args.all || args.mode == Mode::Stop, "--all requires stop");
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
        !args.agent || matches!(args.mode, Mode::Impact | Mode::Callers | Mode::Callees),
        "--agent requires impact, callers or callees"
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
        return doctor::run(&base, args);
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
        Index::require(&base)?;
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
    let swift_only = args.lang.as_deref() == Some("swift")
        || args
            .targets
            .iter()
            .all(|t| position(t).is_some_and(|(p, _, _)| language(p) == Some("swift")));
    let clock = Instant::now();
    // Positions need no graph for routing. Verify saved answers using their own
    // workspace revision before opening the potentially large source index.
    let deferred = !args.needs_snapshot()
        && !query::semantic::available(&base, args)
        && !args.no_index
        && !swift_only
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
            None => Index::isolated(&base)?,
        })
    } else if args.effects || args.needs_snapshot() {
        Some(Index::require(&base)?)
    } else if !args.no_index && (!swift_only || Index::generation(&base).is_ok()) {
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
                    && ws.1 == "rust"
                    && report.ambiguous_rust(i, &base, &ws.0, target, args)?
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
                    effects.effects(i.graph()?, &base, &ws, target, args);
                }
                if let Some(Some(layer)) = layers.get(&ws)
                    && let Some(i) = index.as_ref()
                    && layer.applicable(i, &base, target, args)
                {
                    if (ws.1 == "swift" && args.live(&ws.1)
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
                if let Some(local) = index
                    .as_ref()
                    .and_then(|i| query::indexed(i, &base, &ws, target, args, None))
                {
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
                        && !swift_only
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
const SHORT_HELP: &str = "cg defaults to --compact --max-tokens 2000 for impact, callers, callees and refs in text mode. Use codegraph for regular output.";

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

fn main() -> std::process::ExitCode {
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
            env!("CARGO_PKG_VERSION")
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
            Mode::Impact | Mode::Callers | Mode::Callees | Mode::Refs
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
            } else {
                eprintln!("{e:#}")
            }
            1.into()
        }
    }
}
