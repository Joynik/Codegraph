mod lsp;
mod query;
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

#[derive(Clone, Copy, ValueEnum, PartialEq)]
enum Mode {
    Def,
    Refs,
    Callers,
    Callees,
    Impact,
}
#[derive(Parser)]
#[command(
    version,
    about = "Local code relationships. Use NAME, Owner.name or FILE:LINE:COLUMN (1-based Unicode)."
)]
struct Args {
    #[arg(value_enum)]
    mode: Mode,
    #[arg(required = true)]
    targets: Vec<String>,
    #[arg(long)]
    root: Option<PathBuf>,
    #[arg(long,value_parser=["rust","python","typescript","swift"])]
    lang: Option<String>,
    #[arg(long,default_value_t=4,value_parser=clap::value_parser!(u64).range(1..=16))]
    depth: u64,
    #[arg(long,default_value_t=60,value_parser=clap::value_parser!(u64).range(1..=2000))]
    max_results: u64,
    #[arg(long,default_value_t=45,value_parser=clap::value_parser!(u64).range(1..=600))]
    timeout: u64,
    #[arg(long)]
    json: bool,
    /// Expand test sites instead of counting them in call trees.
    #[arg(long)]
    tests: bool,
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
fn language(file: &Path) -> Option<&'static str> {
    match file.extension()?.to_str()? {
        "rs" => Some("rust"),
        "py" | "pyi" => Some("python"),
        "ts" | "tsx" | "mts" | "cts" => Some("typescript"),
        "swift" => Some("swift"),
        _ => None,
    }
}
fn position(s: &str) -> Option<(&Path, usize, usize)> {
    let (a, c) = s.rsplit_once(':')?;
    let (f, l) = a.rsplit_once(':')?;
    Some((Path::new(f), l.parse().ok()?, c.parse().ok()?))
}
fn workspace(args: &Args) -> Result<(PathBuf, String)> {
    let base = args
        .root
        .as_deref()
        .unwrap_or(Path::new("."))
        .canonicalize()?;
    let file = args
        .targets
        .iter()
        .find_map(|s| position(s))
        .map(|(p, _, _)| base.join(p).canonicalize())
        .transpose()?;
    let lang = args
        .lang
        .as_deref()
        .or_else(|| file.as_deref().and_then(language));
    let start = file.as_deref().and_then(Path::parent).unwrap_or(&base);
    for root in start.ancestors() {
        let mut found = vec![];
        for (name, markers) in [
            ("rust", &["Cargo.toml"][..]),
            ("python", &["pyproject.toml", "setup.py"][..]),
            ("typescript", &["tsconfig.json", "package.json"][..]),
            ("swift", &["Package.swift", "project.yml"][..]),
        ] {
            if lang.is_none_or(|l| l == name) && markers.iter().any(|m| root.join(m).is_file()) {
                found.push(name)
            }
        }
        ensure!(found.len() < 2, "multiple languages: use --lang");
        if let Some(name) = found.first() {
            return Ok((root.to_owned(), name.to_string()));
        }
        if args.root.is_some() && root == base {
            break;
        }
    }
    Ok((base, lang.context("specify --root and --lang")?.to_owned()))
}
struct Project {
    root: PathBuf,
    lang: String,
    server: lsp::Server,
    opened: HashSet<String>,
    files: HashMap<String, String>,
}
fn run(args: &Args) -> Result<bool> {
    let (root, lang) = workspace(args)?;
    let cmd = Config::load(args.config.as_deref())?.command(&lang, &root);
    let server = lsp::Server::start(&cmd, &root, lang == "rust", args.timeout)?;
    let mut project = Project {
        root,
        lang,
        server,
        opened: HashSet::new(),
        files: HashMap::new(),
    };
    let mut report = query::Report::default();
    for target in &args.targets {
        if let Err(e) = project.query(target, args, &mut report) {
            report.errors.push(format!("{target}: {e:#}"));
        }
    }
    drop(project);
    report.print(args.json);
    Ok(report.errors.is_empty() && report.omitted == 0)
}
fn main() -> std::process::ExitCode {
    let args = Args::parse();
    match run(&args) {
        Ok(true) => std::process::ExitCode::SUCCESS,
        Ok(false) => 2.into(),
        Err(e) => {
            if args.json {
                println!("{}", json!({"error":format!("{e:#}")}))
            } else {
                eprintln!("{e:#}")
            }
            1.into()
        }
    }
}
