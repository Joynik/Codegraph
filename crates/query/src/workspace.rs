mod membership;
use super::*;
pub(crate) use membership::{Discovery, Membership};
use std::hash::{Hash, Hasher};
use xxhash_rust::xxh3::Xxh3;

pub type Workspace = (PathBuf, String);
pub(crate) fn marker(root: &Path, lang: &str) -> bool {
    let names: &[&str] = match lang {
        "rust" => &["Cargo.toml"],
        "python" => &["pyproject.toml", "setup.py"],
        "typescript" => codegraph::syntax::typescript::DEPENDENCIES,
        "dart" => codegraph::syntax::dart::DEPENDENCIES,
        "swift" => codegraph::syntax::swift::DEPENDENCIES,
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
fn file_stamp(meta: fs::Metadata) -> Result<u64> {
    use std::os::unix::fs::MetadataExt;
    let mut h = Xxh3::new();
    (
        meta.len(),
        meta.modified()?,
        meta.ino(),
        meta.ctime(),
        meta.ctime_nsec(),
    )
        .hash(&mut h);
    Ok(h.finish())
}
impl Stamp {
    // Cargo can create a lockfile during initial server loading. Record only
    // this new input. Never mask edits to existing inputs made during startup.
    pub fn record_initial_lock(&mut self, root: &Path, lang: &str) -> Result<()> {
        if lang == "rust" {
            let lock = root.join("Cargo.lock");
            if !self.files.contains_key(&lock)
                && let Ok(meta) = lock.metadata()
            {
                self.files.insert(lock, file_stamp(meta)?);
            }
        }
        Ok(())
    }
}
pub fn stamp(root: &Path, explicit: &[PathBuf], lang: &str) -> Result<Stamp> {
    let mut files = std::collections::BTreeMap::new();
    let mut record = |path: &Path, meta: fs::Metadata| -> Result<()> {
        files.insert(path.to_owned(), file_stamp(meta)?);
        Ok(())
    };
    let mut apps = std::collections::BTreeSet::new();
    codegraph::visit_with_apps(
        root,
        &mut |p| {
            if (p
                .file_name()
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
                }))
                && let Some(m) = codegraph::source::optional(p.metadata())
            {
                record(p, m)?;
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
    for name in dependency_files(lang).iter().copied().chain([
        ".codegraph/index.toml",
        ".codegraph/config.toml",
        ".venv/pyvenv.cfg",
    ]) {
        let p = root.join(name);
        if let Ok(meta) = p.metadata() {
            record(&p, meta)?;
        }
    }
    let mut hash = Xxh3::new();
    apps.hash(&mut hash);
    if lang == "python" {
        python_inputs(root).hash(&mut hash);
    }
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
    let mut discovery = membership::Discovery::default();
    let mut resolve = |start: &Path, base: &Path, lang: &str, explicit| {
        discovery.resolve(base, nearest(start, base, lang, explicit), args)
    };
    if let Some((file, _, _)) = position(target) {
        let file = base.join(file).canonicalize()?;
        ensure!(
            !codegraph::Exclusions::load(base)?.matches(&file, false),
            "file excluded by project settings"
        );
        let lang = language(&file).context("unsupported file")?;
        ensure!(
            args.lang.as_deref().is_none_or(|l| l == lang),
            "wrong language"
        );
        return Ok(resolve(
            file.parent().context("missing parent")?,
            base,
            lang,
            args.root.is_some(),
        ));
    }
    // Prefer indexed owners over unrelated declarations of the same short name.
    if let Some(index) = index
        && let Some((owner, _)) = target.rsplit_once('.')
        && !owner.is_empty()
    {
        let graph = index.graph()?;
        let mut exact = std::collections::BTreeSet::new();
        let mut workspace = None;
        let mut conflict = false;
        for (id, f) in graph
            .definitions()
            .filter(|(id, f)| f.matches_target(&graph.files[id.0].path, target))
        {
            let module = &graph.files[id.0];
            let Some(lang) = language(&module.path) else {
                continue;
            };
            if args.lang.as_deref().is_some_and(|l| l != lang) {
                continue;
            }
            let path = base.join(&module.path);
            let ws = resolve(
                path.parent().unwrap_or(base),
                base,
                lang,
                args.safe || args.root.is_some(),
            );
            conflict |= workspace.as_ref().is_some_and(|first| *first != ws);
            workspace = Some(ws);
            exact.insert(format!(
                "{target} {}:{}:{}",
                module.path.display(),
                f.line,
                f.col
            ));
            if exact.len() > 3 {
                exact.pop_last();
            }
        }
        if conflict {
            return Err(Ambiguous(exact.into_iter().collect()).into());
        }
        if let Some(ws) = workspace {
            return Ok(ws);
        }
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
        let ws = resolve(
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
    Ok(resolve(base, base, lang, args.root.is_some()))
}

pub fn grouped(base: &Path, args: &Args) -> Result<Vec<Workspace>> {
    let mut discovery = membership::Discovery::default();
    let mut resolve = |start: &Path, base: &Path, lang: &str, explicit| {
        discovery.resolve(base, nearest(start, base, lang, explicit), args)
    };
    let mut candidates = HashSet::new();
    visit(base, &mut |p| {
        if let Some(lang) = language(p)
            && args.lang.as_deref().is_none_or(|l| l == lang)
        {
            let ws = resolve(p.parent().unwrap_or(base), base, lang, args.root.is_some());
            if lang != "swift"
                || args.mode == Mode::Doctor
                || args.lang.is_some()
                || marker(&ws.0, lang)
            {
                candidates.insert(ws);
            }
        }
        Ok(())
    })?;
    let mut roots: Vec<_> = candidates.into_iter().collect();
    roots.sort_by(|a, b| (&a.1, &a.0).cmp(&(&b.1, &b.0)));
    Ok(roots)
}

pub fn for_start(base: &Path, args: &Args) -> Result<Vec<Workspace>> {
    let roots = grouped(base, args)?;
    ensure!(
        !roots.is_empty(),
        "no Rust, Python, Swift, Dart or JS/TS workspace found"
    );
    Ok(roots)
}

pub fn hash_environment(hash: &mut impl Hasher) {
    for key in [
        "CODEGRAPH_MAX_FILE_MIB",
        "CODEGRAPH_PARSE_TIMEOUT_MS",
        "CODEGRAPH_INDEX_INPUT_MIB",
        "VIRTUAL_ENV",
        "PYTHONHOME",
        "XDG_CACHE_HOME",
        "CONDA_PREFIX",
        "UV_PROJECT_ENVIRONMENT",
        "TY_PYTHON",
        "SWIFTPM_MODULECACHE_OVERRIDE",
        "RUSTUP_TOOLCHAIN",
        "RUSTFLAGS",
        "CARGO_HOME",
        "NODE_PATH",
        "PYTHONPATH",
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
        if codegraph::graph::file_module(&file.path) == Some(owner) {
            return None;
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

pub fn hash_search_path(hash: &mut impl Hasher, program: &str) {
    // Codex prepends a new helper directory on each shell call.
    // Keep all real tool directories in order, including any that supply the server.
    for path in std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()) {
        if path.parent().is_some_and(|p| p.ends_with("tmp/arg0-macos"))
            && path
                .file_name()
                .is_some_and(|n| n.to_string_lossy().starts_with("codex-arg0"))
            && (Path::new(program).is_absolute() || !path.join(program).is_file())
        {
            continue;
        }
        path.hash(hash);
    }
}

pub(crate) fn executable(root: &Path, name: &str) -> Option<PathBuf> {
    use std::os::unix::fs::MetadataExt;
    let path = std::env::var_os("PATH")?;
    let program = Path::new(name);
    let binary = if program.components().count() > 1 {
        root.join(program)
    } else {
        std::env::split_paths(&path)
            .map(|dir| root.join(dir).join(program))
            .find(|p| {
                p.metadata()
                    .is_ok_and(|m| m.is_file() && m.mode() & 0o111 != 0)
            })?
    };
    let metadata = binary.metadata().ok()?;
    if !metadata.is_file() || metadata.mode() & 0o111 == 0 {
        return None;
    }
    Some(binary)
}

pub fn command_id(root: &Path, cmd: &[String]) -> Option<u64> {
    use std::os::unix::fs::MetadataExt;
    let mut hash = Xxh3::new();
    cmd.hash(&mut hash);
    hash_search_path(&mut hash, cmd.first()?);
    let binary = executable(root, cmd.first()?)?;
    let scripts = cmd
        .iter()
        .skip(1)
        .map(|arg| root.join(arg))
        .filter(|p| p.is_file());
    for file in [binary].into_iter().chain(scripts) {
        let m = file.metadata().ok()?;
        (file, m.dev(), m.ino(), m.len(), m.ctime(), m.ctime_nsec()).hash(&mut hash);
    }
    Some(hash.finish())
}

// A qualified target can disambiguate a neighboring method in the same batch.
// Use only original anchors so the result does not depend on request order.
pub fn batch_methods(
    graph: &codegraph::graph::Graph,
    args: &Args,
    targets: &[String],
) -> HashMap<String, String> {
    use codegraph::graph::Id;
    let names: HashSet<_> = targets.iter().map(String::as_str).collect();
    let mut by_name: HashMap<&str, Vec<Id>> = HashMap::new();
    let anchor_names: HashSet<_> = targets
        .iter()
        .filter_map(|t| t.rsplit_once('.').map(|(_, name)| name))
        .collect();
    let mut labels = HashMap::new();
    for (id, f) in graph.definitions() {
        if args
            .lang
            .as_deref()
            .is_some_and(|l| language(&graph.files[id.0].path) != Some(l))
        {
            continue;
        }
        if names.contains(f.name.as_str()) {
            by_name.entry(&f.name).or_default().push(id);
        }
        if !f.owner.is_empty()
            && anchor_names.contains(f.name.as_str())
            && names.contains(f.label().as_str())
        {
            labels
                .entry(f.label())
                .and_modify(|v| *v = None)
                .or_insert(Some(id));
        }
    }
    if !by_name.values().any(|ids| ids.len() > 1) {
        return HashMap::new();
    }
    let usable = |id: Id| !graph.files[id.0].incomplete && !graph.function(id).test;
    let mut neighbors = HashSet::new();
    for id in labels.values().copied().flatten().filter(|id| usable(*id)) {
        neighbors.extend(
            graph
                .incoming(id)
                .filter(|(_, c)| !c.callback && !c.render)
                .map(|(from, _)| from),
        );
        neighbors.extend(
            graph
                .function(id)
                .calls
                .iter()
                .filter(|c| !c.callback && !c.render)
                .filter_map(|call| call.to),
        );
    }
    let mut resolved = HashMap::new();
    for (name, ids) in by_name {
        if ids.len() < 2 {
            continue;
        }
        let mut linked = ids.iter().copied().filter(|id| neighbors.contains(id));
        let Some(id) = linked.next() else { continue };
        let f = graph.function(id);
        if linked.next().is_none()
            && usable(id)
            && !f.owner.is_empty()
            && ids
                .iter()
                .all(|&other| other == id || graph.function(other).owner != f.owner)
        {
            resolved.insert(name.to_owned(), f.label());
        }
    }
    resolved
}

// Dependency changes can affect definitions without touching a source file.
// Inspect only environment markers and package directories, never package trees.
pub fn python_inputs(root: &Path) -> u64 {
    python_dependencies(root, &[])
}
pub fn python_modules(graph: &codegraph::graph::Graph) -> Vec<PathBuf> {
    // Check imports and their package initializers, without scanning entire environments.
    let mut modules = std::collections::BTreeSet::new();
    for file in graph
        .files
        .iter()
        .filter(|f| language(&f.path) == Some("python"))
    {
        for relation in file.relations.iter().filter(|r| r.kind == "import") {
            let Some((name, source)) = relation.detail.split_once(" from ") else {
                continue;
            };
            if source.len() > 512
                || source.starts_with('/')
                || !source.split('/').all(|part| {
                    !part.is_empty() && part.chars().all(|c| c == '_' || c.is_alphanumeric())
                })
            {
                continue;
            }
            let mut path = PathBuf::new();
            for part in source.split('/') {
                path.push(part);
                modules.insert(path.clone());
            }
            if name != "*"
                && !name.is_empty()
                && name.chars().all(|c| c == '_' || c.is_alphanumeric())
            {
                modules.insert(path.join(name));
            }
        }
    }
    modules.into_iter().collect()
}

pub fn python_dependencies(root: &Path, modules: &[PathBuf]) -> u64 {
    use std::os::unix::fs::MetadataExt;
    let mut hash = Xxh3::new();
    let mut record = |path: PathBuf| {
        path.hash(&mut hash);
        if let Ok(m) = path.metadata() {
            (m.dev(), m.ino(), m.len(), m.ctime(), m.ctime_nsec()).hash(&mut hash);
        }
    };
    for name in [
        "pyproject.toml",
        "setup.py",
        "setup.cfg",
        "ty.toml",
        "requirements.txt",
        "requirements-dev.txt",
        "constraints.txt",
        "uv.lock",
        "poetry.lock",
        "Pipfile",
        "Pipfile.lock",
        "pdm.lock",
        ".python-version",
    ] {
        record(root.join(name));
    }
    let mut envs = std::collections::BTreeSet::from([root.join(".venv")]);
    for var in ["VIRTUAL_ENV", "CONDA_PREFIX", "UV_PROJECT_ENVIRONMENT"] {
        if let Some(value) = std::env::var_os(var).filter(|v| !v.is_empty()) {
            envs.insert(root.join(value));
        }
    }
    let mut search = Vec::new();
    if let Some(value) = std::env::var_os("PYTHONPATH") {
        search.extend(std::env::split_paths(&value).filter(|p| p.is_absolute()));
    }
    for env in envs {
        record(env.join("pyvenv.cfg"));
        record(env.join("bin/python"));
        record(env.join("conda-meta/history"));
        search.push(env.join("Lib/site-packages"));
        let lib = env.join("lib");
        if let Ok(entries) = fs::read_dir(&lib) {
            let mut versions = entries
                .flatten()
                .filter(|e| {
                    e.file_name()
                        .to_str()
                        .is_some_and(|v| v.starts_with("python3"))
                })
                .map(|e| e.path())
                .collect::<Vec<_>>();
            versions.sort_unstable();
            for path in versions {
                search.push(path.join("site-packages"));
            }
        }
    }
    for site in search {
        record(site.clone());
        if !site.is_dir() {
            continue;
        }
        for module in modules {
            let path = site.join(module);
            for ext in ["py", "pyi"] {
                record(path.with_extension(ext));
                record(path.join("__init__").with_extension(ext));
            }
        }
    }
    hash.finish()
}

pub fn dependency_files(lang: &str) -> &'static [&'static str] {
    match lang {
        "rust" => &[
            "Cargo.lock",
            "rust-toolchain",
            "rust-toolchain.toml",
            ".cargo/config.toml",
            ".cargo/config",
        ],
        "dart" => &[
            "pubspec.yaml",
            "pubspec.lock",
            "analysis_options.yaml",
            ".dart_tool/package_config.json",
        ],
        "swift" => &[
            "Package.swift",
            "Package.resolved",
            "project.yml",
            "buildServer.json",
        ],
        "typescript" => &[
            "package-lock.json",
            "yarn.lock",
            "pnpm-lock.yaml",
            "node_modules/typescript/package.json",
            "node_modules/.package-lock.json",
            "node_modules/.modules.yaml",
        ],
        _ => &[],
    }
}
pub fn dependency_stamp(root: &Path, lang: &str) -> u64 {
    use std::os::unix::fs::MetadataExt;
    let mut hash = Xxh3::new();
    for name in dependency_files(lang)
        .iter()
        .copied()
        .chain([".codegraph/index.toml"])
    {
        if let Ok(m) = root.join(name).metadata() {
            (name, m.dev(), m.ino(), m.len(), m.ctime(), m.ctime_nsec()).hash(&mut hash);
        }
    }
    hash.finish()
}
