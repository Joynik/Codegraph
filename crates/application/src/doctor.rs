//! Inspect selected policies separately from available backends. Only --check runs providers.
use super::*;
mod output;
mod scope;
use analysis::{Backend, Policy};
pub(super) use scope::is_global;
use std::collections::BTreeMap;

fn label(root: &Path, base: &Path) -> String {
    match root
        .strip_prefix(base)
        .unwrap_or(root)
        .to_string_lossy()
        .as_ref()
    {
        "" => ".".into(),
        path => path.into(),
    }
}
fn section(lang: &str) -> &str {
    codegraph_languages::settings()
        .find(|(_, s)| s.name == lang)
        .map_or(lang, |(section, _)| section)
}

pub fn warn(base: &Path, args: &Args, options: &settings::Options) {
    let mut languages = None;
    for (lang, configured) in &options.configured {
        if args.lang.as_deref().is_some_and(|l| l != lang)
            || *configured == Policy::Syntax
            || args.policy(lang) != Policy::Syntax
        {
            continue;
        }
        let present = languages.get_or_insert_with(|| {
            let mut present = HashSet::new();
            let _ = workspace::visit(base, &mut |path| {
                if let Some(lang) = language(path) {
                    present.insert(lang);
                }
                Ok(())
            });
            present
        });
        if !present.contains(lang.as_str()) {
            continue;
        }
        let why = if native::requested(options, lang) {
            "Native worker unavailable"
        } else if options.lsp_enabled.get(lang) != Some(&true) {
            "LSP disabled"
        } else if !options.lsp_commands.contains(lang) {
            "LSP command missing"
        } else {
            "server unavailable"
        };
        let message = format!("{lang}: {why}. Using syntax. Run codegraph doctor --lang {lang}.");
        if args.events {
            args.progress(
                "analysis.fallback",
                &message,
                json!({"language":lang,"configured":configured,"effective":"syntax","reason":why}),
            );
        } else {
            eprintln!("{message}");
        }
    }
}

struct Probe<'a> {
    base: &'a Path,
    args: &'a Args,
    options: &'a settings::Options,
    config: &'a Config,
    root: &'a Path,
    lang: &'a str,
    files: &'a [PathBuf],
}
#[derive(serde::Serialize)]
struct Check {
    name: &'static str,
    status: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    hint: Option<String>,
}
impl Check {
    fn new(name: &'static str, status: &'static str, hint: impl Into<String>) -> Self {
        Self {
            name,
            status,
            hint: matches!(status, "failed" | "disabled" | "partial").then(|| hint.into()),
        }
    }
}
fn usable(status: &str) -> bool {
    matches!(status, "ready" | "verified" | "partial")
}
impl Probe<'_> {
    fn syntax(&self) -> Check {
        let status = if !self.args.check {
            "ready"
        } else if self.files.iter().any(|path| {
            let file = self.root.join(path);
            codegraph::source::read(self.root, &file)
                .is_ok_and(|text| codegraph::parse_source(path, &text).is_ok_and(|t| t.is_some()))
        }) {
            "verified"
        } else {
            "failed"
        };
        Check::new(
            "syntax",
            status,
            "Check file encoding, size and parser support.",
        )
    }
    fn request(&self) -> Result<()> {
        let cmd =
            Config::load(self.base, self.args.config.as_deref())?.command(self.lang, self.root)?;
        let mut args = self.args.clone();
        args.policies.insert(self.lang.into(), Policy::Dynamic);
        args.no_index = true;
        let mut p = Project::start(self.root, self.lang, &cmd, &args, None)?;
        p.server.reset_deadline(args.rpc_timeout);
        let uri = p.open(&self.root.join(&self.files[0]))?;
        let caps = &p.server.caps;
        let has = |key: &str| caps[key] == true || caps[key].is_object();
        let (method, params) = if has("definitionProvider") {
            (
                "textDocument/definition",
                json!({"textDocument":{"uri":uri},"position":{"line":0,"character":0}}),
            )
        } else if has("documentLinkProvider") {
            (
                "textDocument/documentLink",
                json!({"textDocument":{"uri":uri}}),
            )
        } else if has("documentSymbolProvider") {
            (
                "textDocument/documentSymbol",
                json!({"textDocument":{"uri":uri}}),
            )
        } else if has("referencesProvider") {
            (
                "textDocument/references",
                json!({"textDocument":{"uri":uri},"position":{"line":0,"character":0},"context":{"includeDeclaration":true}}),
            )
        } else {
            bail!("no supported request")
        };
        let reply = p.server.call(method, params)?;
        ensure!(
            reply.is_null()
                || reply.is_array()
                || (method == "textDocument/definition"
                    && reply["uri"].is_string()
                    && reply["range"].is_object()),
            "invalid reply"
        );
        Ok(())
    }
    fn lsp(&self) -> Check {
        let lang = self.lang;
        let key = section(lang);
        let (state, hint) = if !profiles::compiled(lang) {
            (
                "disabled",
                format!("Install a build with {lang} LSP support."),
            )
        } else if self.options.lsp_enabled.get(lang) != Some(&true) {
            (
                "disabled",
                format!("Set enabled = true and command in [{key}-lsp]."),
            )
        } else if !self.options.lsp_commands.contains(lang) {
            ("failed", format!("Set command in [{key}-lsp]."))
        } else if self.config.identity(lang, self.root).is_none()
            || self.options.unavailable.iter().any(|l| l == lang)
                && !native::requested(self.options, lang)
        {
            (
                "failed",
                format!("Check [{key}-lsp].command, its script and PATH."),
            )
        } else if !self.args.check {
            ("ready", String::new())
        } else if self.request().is_ok() {
            ("verified", String::new())
        } else {
            (
                "failed",
                format!("Check [{key}-lsp].command, project dependencies and server capabilities."),
            )
        };
        Check::new("lsp", state, hint)
    }
    fn native(&self, checks: &mut Vec<Check>) -> &'static str {
        let lang = self.lang;
        let found = native::binary(lang).is_some();
        checks.push(Check::new(
            "worker",
            if found { "ready" } else { "failed" },
            format!("Install codegraph-native-{lang} beside codegraph or select syntax."),
        ));
        let mut ready = found;
        if let Some(needs) = native::requirements(lang) {
            for (name, pass, fix) in needs(
                self.root,
                workspace::executable,
                self.args
                    .check
                    .then_some(std::time::Duration::from_secs(self.args.timeout)),
            ) {
                ready &= pass != Some(false);
                checks.push(Check::new(
                    name,
                    match pass {
                        Some(true) => "ready",
                        Some(false) => "failed",
                        None => "unchecked",
                    },
                    fix,
                ));
            }
        }
        if !ready {
            return "failed";
        }
        if !self.args.check {
            return "ready";
        }
        let mut args = self.args.clone();
        args.lang = Some(lang.into());
        args.policies.insert(lang.into(), Policy::Native);
        args.root = Some(self.root.to_owned());
        let _scope = native::scope(self.root, &args, self.options);
        let (status, hint) = match codegraph::native::probe(self.root, self.files) {
            Ok(0) => ("verified", ""),
            Ok(_) => (
                "partial",
                "Some files have incomplete Native analysis. Inspect index coverage.",
            ),
            Err(_) => (
                "failed",
                "Check the worker version, project environment and Native timeout.",
            ),
        };
        checks.push(Check::new("native", status, hint));
        status
    }
}

pub fn run(base: &Path, args: &Args, global: bool) -> Result<bool> {
    ensure!(
        args.targets.is_empty() && !args.no_index && !args.detach,
        "doctor takes no targets or session options"
    );
    let config = Config::load(base, args.config.as_deref())?;
    let options = settings::options(base, args.config.as_deref())?;
    let (watcher, policies) = if global {
        (false, options.policies.clone())
    } else {
        session::shared::diagnostics(base, &options)?
    };
    let index = if global {
        json!({"index":null,"languages":{}})
    } else if base.join(".codegraph/cache").is_dir() || !base.join(".codegraph").exists() {
        query::semantic::summary(base, args)?
    } else {
        json!({"index":"missing","languages":{}})
    };
    let mut servers = serde_json::Map::new();
    let mut hints = Vec::new();
    let mut rows = Vec::new();
    let groups = if global {
        scope::samples(base, args)?
    } else {
        let mut groups: BTreeMap<(String, PathBuf), Vec<PathBuf>> = BTreeMap::new();
        let mut discovery = workspace::Discovery::default();
        let mut dirs = HashMap::new();
        workspace::visit(base, &mut |path| {
            if let Some(lang) = language(path)
                && args.lang.as_deref().is_none_or(|l| l == lang)
            {
                let dir = path.parent().unwrap_or(base);
                let root = dirs.entry((lang, dir.to_owned())).or_insert_with(|| {
                    if args.check {
                        discovery.owner(base, path, lang, args)
                    } else {
                        workspace::nearest(dir, base, lang, true).0
                    }
                });
                let selected = groups.entry((lang.to_owned(), root.clone())).or_default();
                if args.check {
                    selected.push(path.strip_prefix(root)?.to_owned());
                }
            }
            Ok(())
        })?;
        groups
    };
    let mut logged = HashSet::new();
    let mut healthy = !groups.is_empty();
    if !healthy {
        hints.push("No matching source files. Check --root, --lang and exclusions.".to_string());
    }
    for ((lang, root), mut files) in groups {
        files.sort();
        let probe = Probe {
            args,
            options: &options,
            config: &config,
            base,
            root: &root,
            lang: &lang,
            files: &files,
        };
        let configured = options.configured[&lang];
        let policy = policies[&lang];
        let dynamic_native = options
            .native
            .get(&lang)
            .is_some_and(|v| v.backend == Backend::Native);
        let fallback =
            configured == Policy::Indexed && options.dynamic_fallback.get(&lang) == Some(&true);
        let active_native = native::requested(&options, &lang) || policy == Policy::Native;
        let mut checks = Vec::new();
        let mut modes = serde_json::Map::new();
        let syntax = probe.syntax();
        let syntax_state = syntax.status;
        modes.insert("syntax".into(), json!(syntax_state));
        checks.push(syntax);
        let need_lsp =
            configured == Policy::Indexed || (configured == Policy::Dynamic && !dynamic_native);
        let mut lsp = "unchecked";
        if args.all || need_lsp {
            let c = probe.lsp();
            lsp = c.status;
            modes.insert("indexed".into(), json!(lsp));
            checks.push(c);
        }
        let mut worker = "unchecked";
        if active_native || (native::known(&lang) && (args.all || (fallback && dynamic_native))) {
            worker = probe.native(&mut checks);
            modes.insert("native".into(), json!(worker));
        }
        if args.all || configured == Policy::Dynamic || fallback {
            modes.insert(
                "dynamic".into(),
                json!(if dynamic_native { worker } else { lsp }),
            );
        }
        let mut status = if active_native {
            worker
        } else if need_lsp {
            lsp
        } else {
            syntax_state
        };
        let mut effective = policy;
        if !usable(status)
            || (need_lsp && !usable(lsp))
            || (configured != Policy::Syntax && policy == Policy::Syntax)
        {
            if usable(status) && configured != Policy::Syntax {
                checks.push(Check::new(
                    "policy",
                    "failed",
                    "Check watcher errors and dynamic fallback availability with codegraph status.",
                ));
            }
            status = "failed";
            effective = Policy::Syntax;
            healthy = false;
        } else if policy == Policy::Native && configured != Policy::Native {
            effective = Policy::Dynamic;
        }
        let backend = if effective == Policy::Syntax {
            "syntax"
        } else if active_native {
            "native"
        } else {
            "lsp"
        };
        let executable = if active_native {
            if native::binary(&lang).is_some() {
                "native"
            } else {
                "missing"
            }
        } else if !need_lsp || lsp == "disabled" {
            "disabled"
        } else if usable(lsp) {
            "found"
        } else {
            "missing"
        };
        if executable == "missing" || !servers.contains_key(&lang) {
            servers.insert(lang.clone(), json!(executable));
        }
        let path = if global {
            String::from("global")
        } else {
            label(&root, base)
        };
        for c in &checks {
            if let Some(h) = &c.hint
                && !(c.status == "disabled" && !need_lsp)
            {
                if !global && options.logging && logged.insert(c.name) {
                    logging::doctor_failure(c.name);
                }
                if args.json {
                    hints.push(format!("{lang} [{path}] {}: {h}", c.name));
                }
            }
        }
        if index["index"] == "current"
            && effective != Policy::Syntax
            && index["languages"][&lang]["state"] != "current"
        {
            hints.push(format!(
                "Refresh {lang} with codegraph index --lang {lang}."
            ));
        }
        rows.push(json!({
            "language":lang,"root":path,"configured":configured,"effective":effective,
            "backend":backend,"dynamic_backend":if dynamic_native{"native"}else{"lsp"},
            "dynamic_fallback":fallback,"status":status,"checks":checks,"modes":modes
        }));
    }
    if !global && index["index"] != "current" {
        hints.push("Run codegraph index to build or refresh the graph.".into());
    }
    if index["skipped"].as_u64().unwrap_or(0) > 0 {
        hints.push("Review skipped files with codegraph index --status.".into());
    }
    let mut seen = HashSet::new();
    hints.retain(|h| seen.insert(h.clone()));
    if args.json {
        let mut report = json!({"version":codegraph_cli::VERSION,"configuration":"valid","servers":servers,
            "index":index["index"],"coverage":index["languages"],"skipped":index["skipped"],"logging":options.logging,"journal":options.journal,"hints":hints,"workspaces":rows,"watcher":watcher,"healthy":healthy,"checked":args.check});
        if global {
            report["scope"] = json!("global");
            report["watcher"] = Value::Null;
        }
        println!("{report}");
    } else {
        let scope = if global {
            "global".into()
        } else {
            format!(
                "index={}  watcher={}",
                index["index"].as_str().unwrap_or("unknown"),
                if watcher { "active" } else { "inactive" }
            )
        };
        println!("Codegraph {}  {scope}", codegraph_cli::VERSION);
        if args.full {
            println!(
                "config=valid  logging={}  journal={}",
                options.logging, options.journal
            );
        }
        output::render(args, rows, &index, &hints, global);
    }
    Ok(healthy)
}
