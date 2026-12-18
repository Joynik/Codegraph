use super::*;
use std::hash::{DefaultHasher, Hash, Hasher};

pub type Workspace = (PathBuf, String);
fn marker(root: &Path, lang: &str) -> bool {
    let names: &[&str] = match lang {
        "rust" => &["Cargo.toml"],
        "python" => &["pyproject.toml", "setup.py"],
        "typescript" => &["jsconfig.json", "tsconfig.json", "package.json"],
        "swift" => &["Package.swift", "project.yml"],
        _ => &[],
    };
    names.iter().any(|m| root.join(m).is_file())
}
fn nearest(start: &Path, base: &Path, lang: &str, explicit: bool) -> Workspace {
    for root in start.ancestors() {
        if marker(root, lang) {
            return (root.to_owned(), lang.into());
        }
        if explicit && root == base {
            break;
        }
    }
    (base.to_owned(), lang.into())
}
pub use codegraph::visit;
// Use metadata only to invalidate a warm session, never to infer code relationships.
pub fn explicit_files(base: &Path, targets: &[String]) -> Vec<PathBuf> {
    targets
        .iter()
        .filter_map(|s| position(s).map(|(path, _, _)| base.join(path)))
        .collect()
}
#[derive(PartialEq, Eq, Hash)]
pub struct Stamp {
    pub boundaries: u64,
    pub files: std::collections::BTreeMap<PathBuf, u64>,
}
pub fn stamp(root: &Path, explicit: &[PathBuf]) -> Result<Stamp> {
    let mut files = Vec::new();
    let mut record = |path: &Path, meta: fs::Metadata| -> Result<()> {
        use std::os::unix::fs::MetadataExt;
        files.push((
            path.to_owned(),
            meta.len(),
            meta.modified()?,
            meta.ino(),
            meta.ctime(),
            meta.ctime_nsec(),
        ));
        Ok(())
    };
    let mut apps = std::collections::BTreeSet::new();
    codegraph::visit_with_apps(
        root,
        &mut |p| {
            if p.file_name()
                .is_some_and(|n| n == "rust-toolchain" || n == "requirements.txt")
                || language(p).is_some()
                || p.extension().is_some_and(|x| {
                    matches!(
                        x.to_str(),
                        Some(
                            "toml"
                                | "lock"
                                | "json"
                                | "jsonc"
                                | "yml"
                                | "yaml"
                                | "cfg"
                                | "ini"
                                | "lockb"
                        )
                    )
                })
            {
                if let Some(m) = codegraph::source::optional(p.metadata()) {
                    record(p, m)?;
                }
            }
            Ok(())
        },
        &mut apps,
    )?;
    // A position can name a file deliberately excluded from discovery.
    // Track that file only, without recursively indexing the excluded tree.
    for path in explicit {
        let p = path.canonicalize()?;
        if !p.starts_with(root) {
            continue;
        }
        record(&p, p.metadata()?)?;
    }
    // These inputs are under directories deliberately excluded from source traversal.
    for name in [
        ".cargo/config.toml",
        ".cargo/config",
        "node_modules/.package-lock.json",
        "node_modules/.modules.yaml",
        "node_modules/typescript/package.json",
        ".venv/pyvenv.cfg",
    ] {
        let p = root.join(name);
        if let Ok(meta) = p.metadata() {
            record(&p, meta)?;
        }
    }
    files.sort_unstable();
    let mut hash = DefaultHasher::new();
    files.dedup();
    apps.hash(&mut hash);
    let files = files
        .into_iter()
        .map(|(p, len, time, ino, c, ns)| {
            let mut h = DefaultHasher::new();
            (len, time, ino, c, ns).hash(&mut h);
            (p, h.finish())
        })
        .collect();
    Ok(Stamp {
        boundaries: hash.finish(),
        files,
    })
}
#[derive(Debug)]
pub struct Ambiguous(pub Vec<String>);
impl std::fmt::Display for Ambiguous {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("multiple candidate workspaces: use --lang, --root or FILE:LINE:COLUMN")
    }
}
impl std::error::Error for Ambiguous {}

pub fn choose(base: &Path, target: &str, args: &Args, index: Option<&Index>) -> Result<Workspace> {
    if let Some((file, _, _)) = position(target) {
        let file = base.join(file).canonicalize()?;
        let lang = language(&file).context("unsupported file")?;
        ensure!(
            args.lang.as_deref().is_none_or(|l| l == lang),
            "wrong language"
        );
        return Ok(nearest(
            file.parent().context("missing parent")?,
            base,
            lang,
            args.root.is_some(),
        ));
    }
    let name = target.rsplit('.').next().unwrap_or(target);
    let mut roots = HashSet::new();
    let mut declarations = HashSet::new();
    let mut locations = std::collections::BTreeSet::new();
    let mut check = |p: &Path| {
        let Some(lang) = language(p) else {
            return Ok(());
        };
        if args.lang.as_deref().is_some_and(|l| l != lang) {
            return Ok(());
        }
        let Some(text) = codegraph::source::optional(codegraph::source::read(base, p)) else {
            return Ok(());
        };
        if !text.contains(name) {
            return Ok(());
        }
        let ws = nearest(
            p.parent().unwrap_or(base),
            base,
            lang,
            args.safe || args.root.is_some(),
        );
        roots.insert(ws.clone());
        if text.lines().enumerate().any(|(row, line)| {
            line.match_indices(name).any(|(at, _)| {
                let prev = line[..at].split_whitespace().next_back();
                let declared = matches!(
                    prev,
                    Some(
                        "def"
                            | "fn"
                            | "func"
                            | "function"
                            | "const"
                            | "let"
                            | "class"
                            | "struct"
                            | "enum"
                            | "type"
                            | "interface"
                    )
                ) && !line[at + name.len()..]
                    .starts_with(|c: char| c.is_alphanumeric() || c == '_');
                if declared {
                    locations.insert(format!(
                        "{name} {}:{}:{}",
                        p.strip_prefix(base).unwrap_or(p).display(),
                        row + 1,
                        line[..at].chars().count() + 1
                    ));
                    if locations.len() > 3 {
                        locations.pop_last();
                    }
                }
                declared
            })
        }) {
            declarations.insert(ws);
        }
        Ok(())
    };
    if let Some(index) = index {
        index.visit(base, name, &mut check)?;
    } else {
        visit(base, &mut check)?;
    }
    let options = if declarations.is_empty() {
        roots
    } else {
        declarations
    };
    if options.len() > 1 {
        return Err(Ambiguous(locations.into_iter().collect()).into());
    }
    if let Some(ws) = options.into_iter().next() {
        return Ok(ws);
    }
    let lang = args
        .lang
        .as_deref()
        .context("no matching source; specify --lang or FILE:LINE:COLUMN")?;
    Ok(nearest(base, base, lang, args.root.is_some()))
}

pub fn for_start(base: &Path, args: &Args) -> Result<Vec<Workspace>> {
    let mut candidates = HashSet::new();
    visit(base, &mut |p| {
        if let Some(lang) = language(p)
            && lang != "swift"
            && args.lang.as_deref().is_none_or(|l| l == lang)
        {
            candidates.insert(nearest(
                p.parent().unwrap_or(base),
                base,
                lang,
                args.root.is_some(),
            ));
        }
        Ok(())
    })?;
    ensure!(
        !candidates.is_empty(),
        "no Rust, Python or JS/TS workspace found"
    );
    let mut roots: Vec<_> = candidates.into_iter().collect();
    roots.sort_by(|a, b| a.1.cmp(&b.1));
    for pair in roots.windows(2) {
        ensure!(
            pair[0].1 != pair[1].1,
            "multiple workspaces for {}: specify a narrower --root",
            pair[0].1
        );
    }
    Ok(roots)
}

pub fn hash_environment(hash: &mut impl Hasher) {
    for key in [
        "VIRTUAL_ENV",
        "RUSTUP_TOOLCHAIN",
        "RUSTFLAGS",
        "CARGO_HOME",
        "NODE_PATH",
        "PYTHONPATH",
        "CODEX_SANDBOX_NETWORK_DISABLED",
    ] {
        std::env::var_os(key).hash(hash);
    }
}

// Correct only an absent owner. Never guess between overloads, free functions
// or conflicting definitions in other files.
pub fn method_owner(index: &Index, args: &Args, target: &str) -> Option<String> {
    if !matches!(args.mode, Mode::Impact | Mode::Callers | Mode::Callees)
        || position(target).is_some()
    {
        return None;
    }
    let (owner, name) = target.split_once('.')?;
    if owner.is_empty() || name.is_empty() || name.contains('.') {
        return None;
    }
    let g = index.graph().ok()?;
    let mut result = None;
    for file in &g.files {
        if args
            .lang
            .as_deref()
            .is_some_and(|l| language(&file.path) != Some(l))
        {
            continue;
        }
        if file.relations.iter().any(|r| {
            r.symbol == owner
                && matches!(
                    r.kind.as_str(),
                    "struct"
                        | "impl"
                        | "trait"
                        | "interface"
                        | "type"
                        | "enum"
                        | "class"
                        | "import"
                )
        }) {
            return None;
        }
        for f in &file.functions {
            if f.owner == owner || f.name == owner {
                return None;
            }
            if f.name == name {
                if result.is_some()
                    || f.owner.is_empty()
                    || f.owner.contains('.')
                    || file.incomplete
                    || (!args.tests && f.test)
                {
                    return None;
                }
                result = Some(f.label());
            }
        }
    }
    result
}
