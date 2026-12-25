//! Command-line parsing and progress reporting.
use clap::{Parser, ValueEnum};
use codegraph_api::Policy;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{path::PathBuf, time::Instant};
pub const VERSION: &str = env!("CODEGRAPH_PRODUCT_VERSION");
#[derive(Clone, Copy, serde::Serialize, Deserialize, ValueEnum, PartialEq)]
pub enum Mode {
    /// Create project files, index sources and warm the servers.
    Init,
    /// Check project or global settings. Use --check for live probes and --full for details.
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
    /// Explain the evidence at a FILE:LINE:COLUMN position.
    Explain,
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
    name="codegraph",version=VERSION,
    disable_version_flag = true,
    about = "Local code relationships. Use NAME, Owner.name or FILE:LINE:COLUMN (1-based Unicode)."
)]
pub struct Args {
    /// Show the installed version.
    #[arg(short='V',visible_short_alias='v',long="version",action=clap::ArgAction::Version)]
    #[serde(skip)]
    pub version: Option<bool>,
    #[arg(skip)]
    #[serde(default)]
    pub operation: u64,
    #[arg(skip)]
    #[serde(default)]
    pub policies: std::collections::BTreeMap<String, Policy>,
    #[arg(skip)]
    #[serde(default)]
    pub snapshot: Option<(u64, u64)>,
    #[arg(skip)]
    #[serde(default)]
    pub adapters: std::collections::BTreeMap<String, Vec<Adapter>>,
    #[arg(skip)]
    #[serde(default)]
    pub expand_batch: bool,
    #[arg(value_enum)]
    pub mode: Mode,
    /// Names, qualified names or file positions.
    pub targets: Vec<String>,
    /// Initialize storage without launching servers (init).
    #[arg(long, conflicts_with = "detach")]
    pub index_only: bool,
    /// Skip project skill installation during init.
    #[arg(long)]
    #[serde(default)]
    pub no_skill: bool,
    /// Build only syntax and IPC facts without launching language servers.
    #[arg(long)]
    pub syntax_only: bool,
    /// Allow Native providers to download missing dependencies for this index run only.
    #[arg(long, conflicts_with_all=["safe","syntax_only","no_index","status","rust_native","detach"])]
    #[serde(skip)]
    pub fetch_deps: bool,
    /// Use a trusted Native worker for Rust calls (index builds, queries only read).
    #[arg(long,value_name="ABSOLUTE_PATH", conflicts_with_all=["safe","syntax_only","no_index","status"])]
    #[serde(default)]
    pub rust_native: Option<PathBuf>,
    /// Inspect freshness and coverage without building an index (index).
    #[arg(long,conflicts_with_all=["syntax_only","foreground"])]
    pub status: bool,
    /// Show reasons and recovery steps for missing, stale or partial coverage.
    #[arg(long, requires = "status")]
    #[serde(default)]
    pub why: bool,
    /// Compare functions in the working tree with a local Git revision (impact).
    #[arg(long,value_name="REV",conflicts_with_all=["safe","no_index","effects","rust_native","context","focus"])]
    #[serde(default)]
    pub since: Option<String>,
    /// Keep the editor client attached until signalled or its parent exits.
    #[arg(long, conflicts_with_all=["detach","no_index"])]
    #[serde(default)]
    pub foreground: bool,
    /// Run configured analyzers on trusted workspaces (doctor).
    #[arg(long)]
    #[serde(skip)]
    pub check: bool,
    /// Show grouped diagnostics and suggested fixes (doctor).
    #[arg(long)]
    #[serde(skip)]
    pub full: bool,
    /// Inspect all supported modes (doctor) or release every client (stop).
    #[arg(long, conflicts_with = "detach")]
    #[serde(default)]
    pub all: bool,
    #[arg(skip)]
    #[serde(default)]
    pub hook_minutes: u64,
    #[arg(skip)]
    #[serde(default)]
    pub idle_timeout: std::collections::BTreeMap<String, u64>,
    #[arg(skip)]
    #[serde(default)]
    pub parent_workspace: bool,
    /// Stream versioned JSON Lines events for index or foreground start.
    #[arg(long, conflicts_with_all=["json","status","detach"])]
    #[serde(default)]
    pub events: bool,
    /// Project directory (default is the current directory).
    #[arg(long)]
    pub root: Option<PathBuf>,
    /// Restrict workspace detection to one language.
    #[arg(long,value_parser=codegraph_languages::LANGUAGES)]
    pub lang: Option<String>,
    /// Maximum call depth.
    #[arg(long,default_value_t=4,value_parser=clap::value_parser!(u64).range(1..=16))]
    pub depth: u64,
    /// Maximum number of results.
    #[arg(long,default_value_t=60,value_parser=clap::value_parser!(u64).range(1..=2000))]
    pub max_results: u64,
    /// Source lines before and after each result (0 disables snippets).
    #[arg(long,default_value_t=0,value_parser=clap::value_parser!(u64).range(0..=20))]
    pub context: u64,
    /// Approximate response cap, one token per three UTF-8 bytes.
    #[arg(long,value_parser=clap::value_parser!(u64).range(32..=1_000_000))]
    pub max_tokens: Option<u64>,
    /// Language server timeout in seconds.
    #[arg(long,default_value_t=45,value_parser=clap::value_parser!(u64).range(1..=600))]
    pub timeout: u64,
    /// Individual LSP request deadline after startup, in seconds.
    #[arg(long,default_value_t=5,value_parser=clap::value_parser!(u64).range(1..=600))]
    pub rpc_timeout: u64,
    /// Time budget per semantic workspace after server startup, in seconds.
    #[arg(long,default_value_t=index_budget(),value_parser=clap::value_parser!(u64).range(1..=86400))]
    #[serde(default = "index_budget")]
    pub index_timeout: u64,
    /// Idle timeout in seconds. Terminal start keeps watching after server release.
    #[arg(long)]
    pub idle: Option<u64>,
    /// Print elapsed milliseconds and server reuse to stderr.
    #[arg(long)]
    pub timings: bool,
    /// Return machine-readable JSON.
    #[arg(long)]
    pub json: bool,
    /// Include candidate effects in named impact queries.
    #[arg(long, conflicts_with = "no_index")]
    pub effects: bool,
    /// Compact call trees with syntax-selected evidence and a default 2000-token estimate.
    #[arg(long, conflicts_with_all=["json","context","enrich"])]
    pub agent: bool,
    /// Ignore the configured agent output default for this request.
    #[arg(long, conflicts_with = "agent")]
    #[serde(default)]
    pub no_agent: bool,
    /// Group relationships by file and shorten repeated paths (text only).
    #[arg(long, conflicts_with = "json")]
    pub compact: bool,
    /// Show source excerpts only for this result symbol (defaults to one line around it).
    #[arg(long)]
    pub focus: Option<String>,
    /// Expand test sites instead of counting them in call trees.
    #[arg(long)]
    pub tests: bool,
    /// Include possible callback registrations and LSP impact implementations as leaves.
    #[arg(long)]
    pub include_possible: bool,
    /// Static analysis in memory without Git, server settings, disk caches or servers.
    #[arg(long, conflicts_with_all=["no_index","config","detach","foreground"])]
    pub safe: bool,
    /// Warm up to eight impact trees during idle time (start only).
    #[arg(long, conflicts_with_all=["no_index","safe","include_possible","context","focus"])]
    pub enrich: bool,
    /// Skip the local source index and its background refresh.
    #[arg(long)]
    pub no_index: bool,
    /// Start or release a hook connection (start, init or stop).
    #[arg(long)]
    pub detach: bool,
    /// Use an explicit trusted server configuration.
    #[arg(long)]
    pub config: Option<PathBuf>,
}
fn index_budget() -> u64 {
    1800
}

impl Args {
    // Each symbol keeps its own limit, including in a remote worker.
    pub fn batch_limit(&self) -> usize {
        let limit = self.max_results as usize;
        if self.expand_batch {
            limit.saturating_mul(self.targets.len()).clamp(limit, 2000)
        } else {
            limit
        }
    }

    pub fn elapsed(&self, stage: &str, start: Instant) {
        if self.timings {
            eprintln!(
                "codegraph {stage}_ms={:.3}",
                start.elapsed().as_secs_f64() * 1000.0
            );
        }
    }
}
impl Args {
    pub fn server_idle(&self, lang: &str) -> u64 {
        self.idle
            .or_else(|| self.idle_timeout.get(lang).copied())
            .unwrap_or_else(|| codegraph_languages::provider(lang).map_or(30, |p| p.idle_seconds))
    }
}

impl Args {
    pub fn policy(&self, lang: &str) -> Policy {
        self.policies.get(lang).copied().unwrap_or_default()
    }
    pub fn saved(&self, lang: &str) -> bool {
        !self.safe
            && !self.no_index
            && !self.syntax_only
            && !matches!(self.policy(lang), Policy::Syntax | Policy::Native)
    }
    pub fn live(&self, lang: &str) -> bool {
        if self.rust_native.is_some()
            && codegraph_languages::provider(lang).is_some_and(|p| p.native)
        {
            return false;
        }
        !self.safe
            && !self.syntax_only
            && match self.policy(lang) {
                Policy::Syntax | Policy::Native => false,
                Policy::Indexed => {
                    !self.no_index && matches!(self.mode, Mode::Index | Mode::Start | Mode::Init)
                }
                Policy::Legacy | Policy::Dynamic => true,
            }
    }
    pub fn needs_snapshot(&self) -> bool {
        !self.no_index
            && self
                .lang
                .as_deref()
                .map_or(!self.policies.is_empty(), |lang| {
                    self.policies.contains_key(lang)
                })
    }
}
pub use codegraph_api::Adapter;
impl Args {
    pub fn progress(&self, event: &'static str, message: &str, mut fields: Value) {
        if self.json || self.detach || !matches!(self.mode, Mode::Start | Mode::Index | Mode::Init)
        {
            return;
        }
        if self.events {
            fields["version"] = json!(1);
            fields["event"] = json!(event);
            println!("{fields}");
        } else {
            eprintln!("[Codegraph] {message}");
        }
    }

    pub fn indexed(&self, update: bool, updated: Option<usize>, partial: bool) {
        let event = match (update, partial) {
            (_, true) => "index.partial",
            (true, false) => "index.updated",
            _ => "index.completed",
        };
        let message = if partial {
            "Indexing incomplete. Check server setup and index --status".into()
        } else if update {
            format!(
                "Index updated (files reprocessed: {})",
                updated.unwrap_or_default()
            )
        } else {
            "Indexing complete".into()
        };
        let mut fields = json!({});
        if let Some(n) = updated {
            fields["updated"] = json!(n);
        }
        self.progress(event, &message, fields);
    }

    pub fn watching(&self, terminal: bool) {
        let lifetime = if self.foreground {
            "foreground"
        } else if terminal {
            "terminal"
        } else {
            "idle"
        };
        self.progress(
            "watch.started",
            &format!("Watch mode active ({lifetime})"),
            json!({"lifetime":lifetime}),
        );
    }
}
