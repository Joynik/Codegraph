use codegraph::{Index, language};
mod callback;
mod lsp;
mod query;
mod session;
mod workspace;
use anyhow::{Context, Result, bail, ensure};
use clap::{Parser, ValueEnum};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
};
use url::Url;

#[derive(Clone, Copy, serde::Serialize, Deserialize, ValueEnum, PartialEq)]
enum Mode {
    /// Prewarm the selected language server and watch the source tree.
    Start,
    /// List registered Tauri calls, optionally filtered by command or frontend function.
    Ipc,
    Def,
    Refs,
    Callers,
    Callees,
    Impact,
}
#[derive(Parser, Clone, serde::Serialize, Deserialize)]
#[command(
    version,
    about = "Local code relationships. Use NAME, Owner.name or FILE:LINE:COLUMN (1-based Unicode)."
)]
struct Args {
    #[arg(value_enum)]
    mode: Mode,
    targets: Vec<String>,
    #[arg(long)]
    root: Option<PathBuf>,
    #[arg(long,value_parser=["rust","python","typescript","swift"])]
    lang: Option<String>,
    #[arg(long,default_value_t=4,value_parser=clap::value_parser!(u64).range(1..=16))]
    depth: u64,
    #[arg(long,default_value_t=60,value_parser=clap::value_parser!(u64).range(1..=2000))]
    max_results: u64,
    /// Source lines before and after each result (0 disables snippets).
    #[arg(long,default_value_t=0,value_parser=clap::value_parser!(u64).range(0..=20))]
    context: u64,
    /// Approximate response cap, one token per three UTF-8 bytes.
    #[arg(long,value_parser=clap::value_parser!(u64).range(32..=1_000_000))]
    max_tokens: Option<u64>,
    #[arg(long,default_value_t=45,value_parser=clap::value_parser!(u64).range(1..=600))]
    timeout: u64,
    /// Keep a private language server for subsequent queries (seconds).
    #[arg(long,value_parser=clap::value_parser!(u64).range(0..=300))]
    idle: Option<u64>,
    #[arg(long)]
    json: bool,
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
    /// Skip the local source index and its background refresh.
    #[arg(long)]
    no_index: bool,
    /// Start in the background independently of the terminal (start only).
    #[arg(long)]
    detach: bool,
    #[arg(long)]
    config: Option<PathBuf>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    rust: Vec<String>,
    python: Vec<String>,
    typescript: Vec<String>,
    swift: Vec<String>,
    prefer_project_tsc: bool,
}
impl Config {
    fn load(path: Option<&Path>) -> Result<Self> {
        let mut defaults = toml::from_str::<toml::Table>(include_str!("../servers.toml"))?;
        let user = std::env::var_os("HOME")
            .map(|h| PathBuf::from(h).join(".config/codegraph/servers.toml"));
        if let Some(file) = path.or(user.as_deref().filter(|p| p.exists())) {
            defaults.extend(toml::from_str::<toml::Table>(&fs::read_to_string(file)?)?);
        }
        Ok(defaults.try_into()?)
    }
    fn command(self, lang: &str, root: &Path) -> Vec<String> {
        match lang {
            "rust" => self.rust,
            "python" => self.python,
            "swift" => self.swift,
            _ => {
                let bin = root.join("node_modules/.bin/tsc");
                if self.prefer_project_tsc
                    && bin.is_file()
                    && fs::read(root.join("node_modules/typescript/package.json"))
                        .ok()
                        .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
                        .and_then(|v| {
                            v["version"]
                                .as_str()?
                                .split('.')
                                .next()?
                                .parse::<u32>()
                                .ok()
                        })
                        .is_some_and(|n| n >= 7)
                {
                    return vec![bin.display().to_string(), "--lsp".into(), "--stdio".into()];
                }
                self.typescript
            }
        }
    }
}
fn position(s: &str) -> Option<(&Path, usize, usize)> {
    let (a, c) = s.rsplit_once(':')?;
    let (f, l) = a.rsplit_once(':')?;
    Some((Path::new(f), l.parse().ok()?, c.parse().ok()?))
}
struct Project {
    root: PathBuf,
    lang: String,
    server: lsp::Server,
    opened: HashSet<String>,
    edges: HashMap<String, Vec<u8>>,
    cache_bytes: usize,
    files: HashMap<String, String>,
}
impl Project {
    fn start(
        root: &Path,
        lang: &str,
        cmd: &[String],
        timeout: u64,
        client: Option<std::fs::File>,
    ) -> Result<Self> {
        let server = lsp::Server::start(cmd, root, lang == "rust", timeout, client)?;
        Ok(Self {
            root: root.to_owned(),
            lang: lang.into(),
            server,
            opened: HashSet::new(),
            edges: HashMap::new(),
            cache_bytes: 0,
            files: HashMap::new(),
        })
    }
    fn batch(&mut self, args: &Args) -> query::Report {
        let index = if !args.no_index
            && self.lang != "swift"
            && !args.targets.is_empty()
            && (self.lang == "rust" || args.targets.iter().any(|t| position(t).is_none()))
        {
            args.root
                .as_deref()
                .filter(|base| self.root.starts_with(base))
                .and_then(|base| {
                    if self.lang == "rust" && base.join("src-tauri").is_dir() {
                        Index::require(base).ok()
                    } else {
                        Index::current(base).ok()
                    }
                })
        } else {
            None
        };
        let mut report = query::Report::default();
        for target in &args.targets {
            let mut per_target = query::Report::default();
            if let Err(e) = self.query(target, args, &mut per_target, index.as_ref()) {
                report.errors.push(format!("{target}: {e:#}"));
            }
            report.merge(per_target, Path::new(""));
        }
        report.capture(self, args.context as usize);
        report
    }
}
fn run(args: &Args) -> Result<bool> {
    let base = args
        .root
        .as_deref()
        .unwrap_or(Path::new("."))
        .canonicalize()?;
    if args.mode == Mode::Start {
        ensure!(
            args.targets.is_empty(),
            "start takes --lang and --root, not symbols"
        );
        let (root, lang) = workspace::for_start(&base, args)?;
        let cmd = Config::load(args.config.as_deref())?.command(&lang, &root);
        let mut request = args.clone();
        request.root = Some(base);
        let idle = args.idle.unwrap_or(session::DEFAULT_IDLE);
        ensure!(idle > 0, "start requires a nonzero idle timeout");
        session::prewarm(&root, &lang, &cmd, &request, idle)?;
        if args.detach {
            if args.json {
                println!(
                    "{}",
                    json!({"requested":true,"root":root,"lang":lang,"idle":idle})
                );
            } else {
                println!("requested {lang} {} idle={idle}s", root.display());
            }
        } else if args.json {
            println!(
                "{}",
                json!({"ready":true,"root":root,"lang":lang,"idle":idle})
            );
        } else {
            println!("ready {lang} {} idle={idle}s", root.display())
        }
        return Ok(true);
    }
    ensure!(!args.detach, "--detach requires start");
    if args.mode == Mode::Ipc {
        ensure!(!args.no_index, "ipc requires the local index");
        return query::ipc(&base, args)?.print(args);
    }
    let mut groups = std::collections::BTreeMap::<workspace::Workspace, Vec<String>>::new();
    let mut report = query::Report::default();
    let swift_only = args.lang.as_deref() == Some("swift")
        || args
            .targets
            .iter()
            .all(|t| position(t).is_some_and(|(p, _, _)| language(p) == Some("swift")));
    let index = if !args.no_index && !swift_only {
        Index::automatic(&base)
    } else {
        None
    };
    for target in &args.targets {
        match workspace::choose(&base, target, args, index.as_ref()) {
            Ok(ws) => {
                if let Some(local) = index
                    .as_ref()
                    .and_then(|i| query::indexed(i, &base, &ws, target, args, None))
                {
                    report.merge(local, Path::new(""));
                } else {
                    groups.entry(ws).or_default().push(target.clone())
                }
            }
            Err(e) => report.errors.push(format!("{target}: {e:#}")),
        }
    }

    // LSP startup can take seconds. Revalidate in the executing process before resolution.
    drop(index);
    for ((root, lang), targets) in groups {
        let cmd = Config::load(args.config.as_deref())?.command(&lang, &root);
        let mut request = args.clone();
        request.targets = targets;
        request.root = Some(base.clone());
        let idle = args
            .idle
            .unwrap_or_else(|| session::active_idle(&root, &lang, &cmd));
        let result = if idle == 0 {
            Project::start(&root, &lang, &cmd, args.timeout, None).map(|mut p| p.batch(&request))
        } else {
            session::request(&root, &lang, &cmd, &request, idle)
        };
        match result {
            Ok(r) => report.merge(
                r,
                if root.starts_with(&base) {
                    root.strip_prefix(&base).unwrap_or(&root)
                } else {
                    Path::new("")
                },
            ),
            Err(e) if !report.errors.is_empty() || args.targets.len() > 1 => {
                report.errors.push(format!("{lang}: {e:#}"))
            }
            Err(e) => return Err(e),
        }
    }
    report.limit(args.max_results as usize);
    report.capture_index(&base, args.context as usize)?;
    report.print(args)
}
fn main() -> std::process::ExitCode {
    if std::env::args_os()
        .nth(1)
        .is_some_and(|s| s == "--session-worker")
    {
        if let Err(e) = session::serve() {
            println!("{e:#}");
            return 1.into();
        }
        return 0.into();
    }
    let mut args = Args::parse();
    if args.focus.is_some() && args.context == 0 {
        args.context = 1;
    }
    if !matches!(args.mode, Mode::Start | Mode::Ipc) && args.targets.is_empty() {
        use clap::CommandFactory;
        Args::command()
            .error(
                clap::error::ErrorKind::MissingRequiredArgument,
                "specify at least one target",
            )
            .exit();
    }
    match run(&args) {
        Ok(true) => std::process::ExitCode::SUCCESS,
        Ok(false) => 2.into(),
        Err(e) => {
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
