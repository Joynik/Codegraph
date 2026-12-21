//! Independent Rust call graph using only rust-analyzer.
#[cfg(feature = "compact")]
#[global_allocator]
static ALLOCATOR: tikv_jemallocator::Jemalloc = tikv_jemallocator::Jemalloc;
mod output;
mod profiles;
use anyhow::{Context, Result, ensure};
use output::Output;
use ra_ap_cfg::{CfgAtom, CfgDiff};
use ra_ap_hir::{HasSource, ModuleDef, PathResolution, Semantics};
use ra_ap_ide::{AnalysisHost, FilePosition, TextSize};
use ra_ap_ide_db::base_db::salsa;
use ra_ap_ide_db::defs::{Definition, IdentClass};
use ra_ap_intern::sym;
use ra_ap_load_cargo::{LoadCargoConfig, ProcMacroServerChoice, load_workspace_at};
use ra_ap_project_model::{CargoConfig, RustLibSource};
use ra_ap_syntax::{
    AstNode, SyntaxKind,
    ast::{self, HasName},
};
use std::io::{self, Write};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    time::Instant,
};
fn analyze(
    root: &Path,
    workspace: &Path,
    roots: &[PathBuf],
    part: usize,
    count: usize,
    out: &mut Output<impl Write>,
) -> Result<()> {
    let start = Instant::now();
    // Discovery may install rust-src. Use only the selected local toolchain.
    let output =
        std::process::Command::new(std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into()))
            .args(["--print", "sysroot"])
            .env("RUSTUP_AUTO_INSTALL", "0")
            .current_dir(workspace)
            .output()?;
    ensure!(
        output.status.success(),
        "cannot locate local Rust toolchain"
    );
    let root_dir = PathBuf::from(std::str::from_utf8(&output.stdout)?.trim());
    let src = std::env::var_os("RUST_SRC_PATH")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute() && p.join("core/src/lib.rs").is_file())
        .unwrap_or_else(|| root_dir.join("lib/rustlib/src/rust/library"));
    ensure!(
        root_dir.is_absolute() && src.join("core/src/lib.rs").is_file(),
        "missing local rust-src component"
    );
    // Cargo 1.97+ supports disposable locks even for lockless workspaces.
    let temp = tempfile::tempdir()?;
    let lock = temp.path().join("Cargo.lock");
    let original = workspace.join("Cargo.lock");
    if original.is_file() {
        std::fs::write(&lock, std::fs::read(&original)?)?;
    }
    // Match Sysroot::tool, including its proxy preference and toolchain override.
    let mut probe = std::process::Command::new(ra_ap_toolchain::Tool::Cargo.prefer_proxy());
    if std::env::var_os("RUSTUP_TOOLCHAIN").is_none() {
        probe.env("RUSTUP_TOOLCHAIN", &root_dir);
    }
    let version = probe
        .arg("--version")
        .current_dir(workspace)
        .env("RUSTUP_AUTO_INSTALL", "0")
        .output()?;
    let private = version.status.success()
        && String::from_utf8_lossy(&version.stdout)
            .split_whitespace()
            .nth(1)
            .and_then(|s| s.split_once('.'))
            .and_then(|(a, b)| {
                Some((
                    a.parse::<u32>().ok()?,
                    b.split('.').next()?.parse::<u32>().ok()?,
                ))
            })
            .is_some_and(|v| v >= (1, 97));
    let mut cargo = CargoConfig {
        all_targets: true,
        set_test: true,
        // Match the default cargo.cfgs used by the rust-analyzer CLI.
        cfg_overrides: ra_ap_project_model::CfgOverrides {
            global: CfgDiff::new(
                vec![
                    CfgAtom::Flag(sym::debug_assertions),
                    CfgAtom::Flag(sym::miri),
                ],
                vec![],
            ),
            ..Default::default()
        },
        sysroot: Some(RustLibSource::Path(
            ra_ap_ide_db::base_db::AbsPathBuf::assert_utf8(root_dir),
        )),
        sysroot_src: Some(ra_ap_ide_db::base_db::AbsPathBuf::assert_utf8(src)),
        ..Default::default()
    };
    cargo
        .extra_env
        .insert("RUSTUP_AUTO_INSTALL".into(), Some("0".into()));
    if private {
        cargo.extra_env.insert(
            "CARGO_RESOLVER_LOCKFILE_PATH".into(),
            Some(lock.to_str().context("lock path")?.into()),
        );
    } else {
        cargo.metadata_extra_args.push("--locked".into());
    }
    let config = LoadCargoConfig {
        load_out_dirs_from_check: false,
        with_proc_macro_server: ProcMacroServerChoice::None,
        prefill_caches: false,
        num_worker_threads: 1,
        proc_macro_processes: 1,
    };
    let partial = std::sync::atomic::AtomicBool::new(false);
    let (db, vfs, _macros) = load_workspace_at(workspace, &cargo, &config, &|msg| {
        if msg.contains("failed") {
            partial.store(true, std::sync::atomic::Ordering::Relaxed);
            eprintln!("{msg}")
        }
    })?;
    let mut host = AnalysisHost::with_database(db);
    let analysis = host.analysis();

    let mut files = vec![];
    let mut peers = HashMap::new();
    for (id, path) in vfs.iter() {
        let Some(abs) = path.as_path() else { continue };
        let path: &Path = abs.as_ref();
        if path.extension().and_then(|s| s.to_str()) != Some("rs") {
            continue;
        }
        let Some(owner) = roots.iter().find(|r| path.starts_with(r)) else {
            continue;
        };
        if owner != workspace {
            if out.graph.is_some() {
                peers.insert(id, path.strip_prefix(root)?.to_owned());
            }
            continue;
        }
        files.push((path.strip_prefix(root)?.to_owned(), id));
    }
    drop(vfs);
    files.sort();
    ensure!(!files.is_empty(), "no Rust files");
    if let Some(g) = &mut out.graph {
        g.workspaces.push(codegraph_api::NativeWorkspace {
            files: files.iter().map(|(p, _)| p.clone()).collect(),
            partial: partial.into_inner(),
            ..Default::default()
        });
    }
    let mut guards = profiles::Guards::default();
    let mut defs = HashMap::new();
    let mut work = Vec::new();
    if out.graph.is_none() {
        eprintln!("files={} load={:?}", files.len(), start.elapsed());
    }
    let parse_start = Instant::now();
    for (i, (path, id)) in files.iter().enumerate() {
        let file_id = *id;
        let text = analysis.file_text(file_id)?;
        // Match Analysis::parse without retaining discovery trees across the workspace.
        let file = ra_ap_syntax::SourceFile::parse(&text, ra_ap_syntax::Edition::CURRENT).tree();
        if out.graph.is_some() && text.contains("cfg") {
            guards.collect(i, path, &file);
        }
        let starts: Vec<_> = std::iter::once(0)
            .chain(text.match_indices('\n').map(|(p, _)| p + 1))
            .collect();
        let point = |offset: TextSize| {
            let pos = usize::from(offset);
            let line = starts.partition_point(|&n| n <= pos);
            (i, line, text[starts[line - 1]..pos].chars().count() + 1)
        };
        for func in file.syntax().descendants().filter_map(ast::Fn::cast) {
            let Some(name) = func.name() else { continue };
            let Some(body) = func.body() else { continue };
            let pos = name.syntax().text_range().start();
            let caller = point(pos);
            if let Some(g) = &mut out.graph {
                use ra_ap_syntax::ast::HasAttrs;
                let owner = func
                    .syntax()
                    .ancestors()
                    .find_map(|n| {
                        if let Some(item) = ast::Impl::cast(n.clone()) {
                            let ty = item.self_ty()?.syntax().text().to_string();
                            return Some(
                                ty.split('<').next()?.rsplit("::").next()?.trim().to_owned(),
                            );
                        }
                        ast::Trait::cast(n)?.name().map(|v| v.text().to_string())
                    })
                    .unwrap_or_default();
                let test = func.attrs().any(test_attribute)
                    || func.syntax().ancestors().any(|node| {
                        if let Some(m) = ast::Module::cast(node.clone()) {
                            return m.name().is_some_and(|n| n.text() == "tests")
                                || m.attrs().any(test_attribute);
                        }
                        ast::Impl::cast(node).is_some_and(|i| i.attrs().any(test_attribute))
                    });
                g.workspaces.last_mut().unwrap().definitions.push(
                    codegraph_api::NativeDefinition {
                        at: caller,
                        name: name.text().to_string(),
                        owner,
                        end: point(body.syntax().text_range().end()).1,
                        test,
                    },
                );
            }
            defs.insert((file_id, pos), caller);
            let mut sites = vec![];
            let mut walk = body.syntax().preorder();
            while let Some(event) = walk.next() {
                let ra_ap_syntax::WalkEvent::Enter(node) = event else {
                    continue;
                };
                if ast::Fn::can_cast(node.kind()) {
                    walk.skip_subtree();
                    continue;
                }
                if let Some(method) = ast::MethodCallExpr::cast(node.clone()) {
                    if let Some(n) = method.name_ref() {
                        sites.push(n.syntax().text_range().start())
                    }
                } else if let Some(call) = ast::CallExpr::cast(node.clone()) {
                    if let Some(ast::Expr::PathExpr(p)) = call.expr()
                        && let Some(n) = p
                            .path()
                            .and_then(|p| p.segment())
                            .and_then(|s| s.name_ref())
                    {
                        sites.push(n.syntax().text_range().start())
                    }
                } else if let Some(call) = ast::MacroCall::cast(node)
                    && let Some(tokens) = call.token_tree()
                {
                    // Inspect literal tokens in arguments without expanding any macros.
                    let mut prev = None;
                    for token in tokens
                        .syntax()
                        .descendants_with_tokens()
                        .filter_map(|e| e.into_token())
                    {
                        if token.kind().is_trivia() {
                            continue;
                        }
                        if token.kind() == SyntaxKind::L_PAREN
                            && let Some(offset) = prev
                        {
                            sites.push(offset)
                        }
                        prev =
                            (token.kind() == SyntaxKind::IDENT).then(|| token.text_range().start());
                    }
                }
            }
            sites.sort_unstable();
            sites.dedup();
            for offset in sites {
                work.push((FilePosition { file_id, offset }, caller, point(offset)))
            }
        }
        if part > 0 {
            continue;
        }
        out.file(i, path)?;
    }
    for d in defs.values().filter(|_| part == 0) {
        out.definition(*d)?;
    }
    let boundary = |n: usize| {
        let mut end = work.len() * n / count;
        while end > 0 && end < work.len() && work[end - 1].1 == work[end].1 {
            end += 1;
        }
        end
    };
    let work = &work[boundary(part)..boundary(part + 1)];
    if out.graph.is_none() {
        eprintln!(
            "defs={} queries={} discovery={:?}",
            defs.len(),
            work.len(),
            parse_start.elapsed()
        );
    }
    drop(analysis);
    let resolve_start = Instant::now();
    let mut hits = 0;
    let limit = setting("CODEGRAPH_NATIVE_SITES", 5000)?;
    let gc = setting("CODEGRAPH_NATIVE_GC", 3)?;
    let threads = setting("CODEGRAPH_NATIVE_THREADS", 3)?;
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(threads)
        .stack_size(12 * 1024 * 1024)
        .build()?;
    let mut packages = Vec::with_capacity(files.len());
    let mut manifests = HashMap::new();
    for (path, _) in &files {
        let package = path.ancestors().skip(1).find(|p| {
            *manifests
                .entry(p.to_path_buf())
                .or_insert_with(|| root.join(p).join("Cargo.toml").is_file())
        });
        packages.push(package);
    }
    let mut batches = 0;
    let mut since_gc = 0;
    let mut collections = 0;
    let mut remote_points = HashMap::new();
    let mut processed = 0;
    {
        let mut rest = work;
        while !rest.is_empty() {
            let mut end = limit.min(rest.len());
            // Prefer a package boundary but coalesce small crates.
            if end < rest.len() {
                if let Some(n) = (limit / 2..=end)
                    .rev()
                    .find(|&n| n > 0 && packages[rest[n - 1].1.0] != packages[rest[n].1.0])
                {
                    end = n;
                }
                while end < rest.len() && rest[end - 1].1 == rest[end].1 {
                    end += 1;
                }
            }
            let (batch, tail) = rest.split_at(end);
            rest = tail;
            let groups: Vec<_> = batch.chunk_by(|a, b| a.0.file_id == b.0.file_id).collect();
            let definitions = &defs;
            let peers = &peers;
            let run = |pool: &rayon::ThreadPool, host: &AnalysisHost| {
                let snapshot = host.raw_database().clone();
                let groups = groups.clone();
                salsa::Cancelled::catch(std::panic::AssertUnwindSafe(|| {
                    pool.install(move || resolve_groups(snapshot, groups, definitions, peers))
                }))
            };
            let results = match run(&pool, &host) {
                Ok(r) => r?,
                Err(e) => {
                    eprintln!("cancelled at {processed}: {e}, retrying serially");
                    host.trigger_cancellation();
                    let serial = rayon::ThreadPoolBuilder::new()
                        .num_threads(1)
                        .stack_size(12 * 1024 * 1024)
                        .build()?;
                    run(&serial, &host).context("serial retry cancelled")??
                }
            };
            ensure!(batch.len() == results.len(), "incomplete batch");
            for ((_, caller, site), dest) in batch.iter().zip(results) {
                let dest = match dest {
                    Some(Target::Peer(id, offset)) => {
                        // File IDs are database-local. Only export source coordinates.
                        let (line, col) = match remote_points.entry((id, offset)) {
                            std::collections::hash_map::Entry::Occupied(v) => *v.get(),
                            std::collections::hash_map::Entry::Vacant(v) => {
                                let text = host.analysis().file_text(id)?;
                                let prefix = text
                                    .get(..usize::from(offset))
                                    .context("invalid target offset")?;
                                *v.insert((
                                    prefix.bytes().filter(|&b| b == b'\n').count() + 1,
                                    prefix
                                        .rsplit('\n')
                                        .next()
                                        .unwrap_or_default()
                                        .chars()
                                        .count()
                                        + 1,
                                ))
                            }
                        };
                        let ws = out
                            .graph
                            .as_mut()
                            .and_then(|g| g.workspaces.last_mut())
                            .context("missing peer workspace")?;
                        ws.external.push((*site, peers[&id].clone(), line, col));
                        None
                    }
                    Some(Target::Outside) => {
                        guards.exclude(*site);
                        None
                    }
                    Some(Target::Local(point)) => Some(point),
                    None => None,
                };
                hits += usize::from(dest.is_some());
                out.site(*caller, *site, dest, &files)?;
            }
            batches += 1;
            processed += batch.len();
            since_gc += batch.len();
            // Workers and all database handles have been dropped at the barrier.
            if processed < work.len() {
                if since_gc >= gc.saturating_mul(limit) {
                    host.trigger_garbage_collection();
                    since_gc = 0;
                    collections += 1;
                } else {
                    host.trigger_cancellation();
                }
            }
        }
    }
    if let Some(ws) = out.graph.as_mut().and_then(|g| g.workspaces.last_mut()) {
        guards.resolve(&mut host, ws, work, &defs, &files, &pool)?;
    }
    if out.graph.is_none() {
        eprintln!(
            "hits={hits} batches={batches} gc={collections} resolve={:?} elapsed={:?}",
            resolve_start.elapsed(),
            start.elapsed()
        );
    }
    Ok(())
}

fn setting(key: &str, default: usize) -> Result<usize> {
    let n = match std::env::var(key) {
        Ok(s) => s.parse()?,
        Err(std::env::VarError::NotPresent) => default,
        Err(e) => return Err(e.into()),
    };
    ensure!(n > 0, "{key} must be positive");
    Ok(n)
}
type Point = (usize, usize, usize);
type Work = (FilePosition, Point, Point);
type Defs = HashMap<(ra_ap_ide::FileId, TextSize), Point>;
#[derive(Clone, Copy)]
enum Target {
    Outside,
    Local(Point),
    Peer(ra_ap_ide::FileId, TextSize),
}
fn resolve_groups(
    snapshot: ra_ap_ide_db::RootDatabase,
    groups: Vec<&[Work]>,
    defs: &Defs,
    peers: &HashMap<ra_ap_ide::FileId, PathBuf>,
) -> Result<Vec<Option<Target>>> {
    use rayon::prelude::*;
    let rows: Result<Vec<_>> = groups
        .into_par_iter()
        .map_with(snapshot, |db, group| -> Result<_> {
            let db = &*db;
            let mut cache = HashMap::new();
            let mut rows = Vec::with_capacity(group.len());
            let mut fallback = HashMap::new();
            let sema = Semantics::new(db);
            let file = sema.parse_guess_edition(group[0].0.file_id);
            for &(pos, _, _) in group {
                let token = file
                    .syntax()
                    .token_at_offset(pos.offset)
                    .right_biased()
                    .context("position")?;
                let parent = token.parent().context("token missing parent")?;
                let special = matches!(token.text(), "into" | "try_into" | "to_string" | "parse");
                let macro_site = ast::TokenTree::can_cast(parent.kind());
                let dual = special;
                let dest = {
                    let function = if macro_site {
                        let mut found = None;
                        let mut ambiguous = false;
                        'outer: for t in sema.descend_into_macros_no_opaque(token.clone(), false) {
                            let Some(class) = t
                                .value
                                .parent()
                                .and_then(|p| IdentClass::classify_node(&sema, &p))
                            else {
                                continue;
                            };
                            for (d, _) in class.definitions() {
                                if let Definition::Function(f) = d {
                                    let f = if dual {
                                        t.value
                                            .parent()
                                            .and_then(|p| p.parent())
                                            .and_then(ast::MethodCallExpr::cast)
                                            .and_then(|m| conversion(&sema, &m))
                                            .unwrap_or(f)
                                    } else {
                                        f
                                    };
                                    if found.is_some_and(|prev| prev != f) {
                                        found = None;
                                        ambiguous = true;
                                        break 'outer;
                                    }
                                    found = Some(f);
                                }
                            }
                        }
                        if ambiguous {
                            None
                        } else {
                            found.or_else(|| joined_call(&sema, &token))
                        }
                    } else if let Some(method) = parent.parent().and_then(ast::MethodCallExpr::cast)
                    {
                        if dual {
                            conversion(&sema, &method).or_else(|| sema.resolve_method_call(&method))
                        } else {
                            sema.resolve_method_call(&method).or_else(|| {
                                let receiver = sema
                                    .type_of_expr(&method.receiver()?)?
                                    .original
                                    .strip_references();
                                let adt = receiver.as_adt()?;
                                if receiver.type_arguments().next().is_some() {
                                    return None;
                                }
                                let methods =
                                    fallback.entry(adt).or_insert_with(|| inherent(db, adt));
                                methods.get(token.text()).copied().flatten()
                            })
                        }
                    } else {
                        parent
                            .ancestors()
                            .find_map(ast::Path::cast)
                            .and_then(|path| match sema.resolve_path(&path) {
                                Some(PathResolution::Def(ModuleDef::Function(f))) => Some(f),
                                _ => None,
                            })
                    };
                    function.map(|f| {
                        *cache
                            .entry(f)
                            .or_insert_with(|| {
                                let source = f.source(db)?;
                                let id = source.file_id.file_id()?.file_id(db);
                                let offset = source.value.name()?.syntax().text_range().start();
                                defs.get(&(id, offset))
                                    .copied()
                                    .map(Target::Local)
                                    .or_else(|| {
                                        peers.contains_key(&id).then_some(Target::Peer(id, offset))
                                    })
                            })
                            .as_ref()
                            .unwrap_or(&Target::Outside)
                    })
                };
                rows.push(dest);
            }
            Ok(rows)
        })
        .collect();
    Ok(rows?.into_iter().flatten().collect())
}
fn main() -> Result<()> {
    let mut args = std::env::args_os().skip(1).peekable();
    let graph = args.next_if(|a| a == "--graph").is_some();
    let prepared = !graph && args.next_if(|a| a == "--prepared").is_some();
    let root = PathBuf::from(args.next().context("missing root")?).canonicalize()?;
    let mut roots = vec![root.clone()];
    for arg in args {
        let path = root.join(arg).canonicalize()?;
        ensure!(path.starts_with(&root), "invalid workspace");
        roots.push(path);
    }
    roots.sort_by_key(|r| std::cmp::Reverse(r.components().count()));
    roots.dedup();
    if roots.len() > 1 && !root.join("Cargo.toml").is_file() {
        roots.retain(|p| p != &root);
    }
    let request = if prepared {
        Some(serde_json::from_reader(io::stdin().lock())?)
    } else {
        None
    };
    let mut out = Output::new(io::BufWriter::new(io::stdout().lock()), request)?;
    if graph {
        out.graph = Some(codegraph_api::NativeGraph {
            version: codegraph_api::GRAPH_PROTOCOL,
            language: "rust".into(),
            workspaces: vec![],
        });
    }
    let slices = setting("CODEGRAPH_NATIVE_SLICES", 1)?;
    ensure!(
        !(prepared || graph)
            || (slices == 1 && std::env::var_os("CODEGRAPH_NATIVE_CHILD").is_none()),
        "prepared mode requires a single process"
    );
    ensure!(slices <= 256, "too many slices");
    if let Some(index) = std::env::var_os("CODEGRAPH_NATIVE_CHILD") {
        let (ws, part): (usize, usize) = serde_json::from_str(&index.to_string_lossy())?;
        ensure!(part < slices, "invalid part");
        analyze(
            &root,
            roots.get(ws).context("workspace")?,
            &roots,
            part,
            slices,
            &mut out,
        )?;
    } else {
        for (i, ws) in roots.iter().enumerate().rev() {
            if slices == 1 || ws != &root {
                analyze(&root, ws, &roots, 0, 1, &mut out)?;
                continue;
            }
            for part in 0..slices {
                let status = std::process::Command::new(std::env::current_exe()?)
                    .args(std::env::args_os().skip(1))
                    .env("CODEGRAPH_NATIVE_CHILD", serde_json::to_string(&(i, part))?)
                    .status()?;
                ensure!(status.success(), "slice {part} failed");
            }
        }
    }
    out.finish()?;
    Ok(())
}

// Follow the four standard conversion cases from rust-analyzer navigation
// (ra_ap_ide 0.0.370, goto_definition.rs), returning the HIR function directly.
// Partial workspaces can lack a generated Deref::Target. An exact nominal
// receiver still identifies unique non-generic inherent methods in its module.
fn inherent(
    db: &ra_ap_ide_db::RootDatabase,
    adt: ra_ap_hir::Adt,
) -> HashMap<String, Option<ra_ap_hir::Function>> {
    use ra_ap_hir::{AssocItem, HasCrate, Impl};
    let mut methods = HashMap::new();
    if !adt.krate(db).origin(db).is_local() {
        return methods;
    }
    for imp in Impl::all_in_module(db, adt.module(db)) {
        if imp.trait_(db).is_some()
            || imp.self_ty(db).as_adt() != Some(adt)
            || imp
                .source(db)
                .is_none_or(|src| src.value.trait_().is_some())
        {
            continue;
        }
        for item in imp.items(db) {
            if let AssocItem::Function(f) = item
                && f.has_self_param(db)
            {
                methods
                    .entry(f.name(db).as_str().to_owned())
                    .and_modify(|v| *v = None)
                    .or_insert(Some(f));
            }
        }
    }
    methods
}

// A missing proc macro leaves argument tokens unexpanded. Only accept
// complete qualified calls at the start of an expression argument.
fn joined_call(
    sema: &Semantics<'_, ra_ap_ide_db::RootDatabase>,
    token: &ra_ap_syntax::SyntaxToken,
) -> Option<ra_ap_hir::Function> {
    use ra_ap_hir::{ItemInNs, ModPath, Name, PathKind};
    let tree = ast::TokenTree::cast(token.parent()?)?;
    let call = ast::MacroCall::cast(tree.syntax().parent()?)?;
    let path = call.path()?.syntax().text().to_string();
    let (ns, name) = path.split_once("::")?;
    if !matches!(ns, "tokio" | "futures" | "futures_util") || !matches!(name, "join" | "try_join") {
        return None;
    }
    let mut parts = vec![Name::new_root(token.text())];
    let mut prev = token.prev_token()?;
    while parts.len() < 16 {
        while prev.kind().is_trivia() {
            prev = prev.prev_token()?;
        }
        match prev.text() {
            "," | "(" | "[" | "{" => break,
            "::" => {}
            ":" => {
                prev = prev.prev_token()?;
                if prev.text() != ":" {
                    return None;
                }
            }
            _ => return None,
        }
        let id = prev.prev_token()?;
        if id.kind() != SyntaxKind::IDENT {
            return None;
        }
        parts.push(Name::new_root(id.text()));
        prev = id.prev_token()?;
    }
    if !(2..16).contains(&parts.len()) {
        return None;
    }
    let path = ModPath::from_segments(PathKind::Plain, parts.into_iter().rev());
    let mut fns = sema
        .resolve_mod_path(call.syntax(), &path)?
        .filter_map(|item| match item {
            ItemInNs::Values(ModuleDef::Function(f)) => Some(f),
            _ => None,
        });
    let first = fns.next()?;
    fns.next().is_none().then_some(first)
}

fn conversion(
    sema: &Semantics<'_, ra_ap_ide_db::RootDatabase>,
    call: &ast::MethodCallExpr,
) -> Option<ra_ap_hir::Function> {
    use ra_ap_hir::{AsAssocItem, AssocItemContainer, CallableKind, HasCrate, sym};
    use ra_ap_ide_db::famous_defs::FamousDefs;
    let db = sema.db;
    let callable = sema.resolve_method_call_as_callable(call)?;
    let CallableKind::Function(method) = callable.kind() else {
        return None;
    };
    let result = callable.return_type(db);
    let famous = FamousDefs(sema, result.krate(db));
    let name = method.name(db);
    let receiver = || Some(callable.receiver_param(db)?.1);
    let (trait_id, method_name, parameters) = match method.as_assoc_item(db)?.container(db) {
        AssocItemContainer::Impl(i) if name == sym::parse && i.self_ty(db).is_str() => (
            famous.core_convert_FromStr()?,
            sym::from_str,
            vec![result.type_arguments().next()?],
        ),
        AssocItemContainer::Trait(t)
            if name == sym::into && Some(t) == famous.core_convert_Into() =>
        {
            (
                famous.core_convert_From()?,
                sym::from,
                vec![result.clone(), receiver()?],
            )
        }
        AssocItemContainer::Trait(t)
            if name == sym::try_into && Some(t) == famous.core_convert_TryInto() =>
        {
            (
                famous.core_convert_TryFrom()?,
                sym::try_from,
                vec![result.type_arguments().next()?, receiver()?],
            )
        }
        AssocItemContainer::Trait(t)
            if name == sym::to_string && Some(t) == famous.alloc_string_ToString() =>
        {
            (
                famous.core_fmt_Display()?,
                sym::fmt,
                vec![receiver()?.strip_reference()],
            )
        }
        _ => return None,
    };
    let function = trait_id.function(db, &method_name)?;
    let target = sema.resolve_trait_impl_method(result, trait_id, function, parameters)?;
    target.as_assoc_item(db)?.implemented_trait(db)?;
    Some(target)
}

fn test_attribute(attr: ast::Attr) -> bool {
    if let Some(ast::Meta::CfgMeta(meta)) = attr.meta() {
        return meta.cfg_predicate().is_some_and(|pred| {
            without_test(&ra_ap_cfg::CfgExpr::parse_from_ast(pred)) == Some(false)
        });
    }
    attr.path()
        .and_then(|p| p.segment())
        .and_then(|s| s.name_ref())
        .is_some_and(|n| n.text() == "test")
}
// Keep target and feature predicates unknown, as in Syntax.
fn without_test(expr: &ra_ap_cfg::CfgExpr) -> Option<bool> {
    use ra_ap_cfg::CfgExpr;
    match expr {
        CfgExpr::Atom(CfgAtom::Flag(name)) if *name == sym::test => Some(false),
        CfgExpr::Not(inner) => without_test(inner).map(|v| !v),
        CfgExpr::All(items) | CfgExpr::Any(items) => {
            let all = matches!(expr, CfgExpr::All(_));
            let mut result = Some(all);
            for item in items {
                match without_test(item) {
                    Some(v) if v != all => return Some(v),
                    None => result = None,
                    _ => {}
                }
            }
            result
        }
        _ => None,
    }
}
