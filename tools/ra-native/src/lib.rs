//! Optional direct rust-analyzer backend for Codegraph call sites.
use anyhow::{Result, ensure};
use codegraph_api::{Point, Source};
use ra_ap_cfg::{CfgAtom, CfgDiff};
use ra_ap_ide::{AnalysisHost, FilePosition, GotoDefinitionConfig, RaFixtureConfig, TextSize};
use ra_ap_intern::sym;
use ra_ap_load_cargo::{LoadCargoConfig, ProcMacroServerChoice, load_workspace_at};
use ra_ap_project_model::{CargoConfig, RustLibSource};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    time::Instant,
};

fn offset(lines: &[(usize, &str)], line: usize, col: usize) -> Option<TextSize> {
    let (start, s) = lines.get(line.checked_sub(1)?)?;
    let n = col.checked_sub(1)?;
    let byte = if s.is_ascii() {
        (n < s.len()).then_some(n)?
    } else {
        s.char_indices().nth(n)?.0
    };
    Some(TextSize::from(u32::try_from(start + byte).ok()?))
}

fn analyze(
    root: &Path,
    workspace: &Path,
    roots: &[PathBuf],
    sources: &[Source],
    resolved: &mut HashMap<Point, Point>,
) -> Result<()> {
    let start = Instant::now();
    let cargo = CargoConfig {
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
        sysroot: Some(RustLibSource::Discover),
        ..Default::default()
    };
    let config = LoadCargoConfig {
        load_out_dirs_from_check: true,
        with_proc_macro_server: ProcMacroServerChoice::Sysroot,
        prefill_caches: false,
        num_worker_threads: 1,
        proc_macro_processes: 1,
    };
    let (db, vfs, _macros) = load_workspace_at(workspace, &cargo, &config, &|msg| {
        if msg.contains("failed") {
            eprintln!("{msg}")
        }
    })?;
    let host = AnalysisHost::with_database(db);
    let analysis = host.analysis();
    let ids: HashMap<PathBuf, _> = vfs
        .iter()
        .filter_map(|(id, path)| {
            let path: &Path = path.as_path()?.as_ref();
            Some((path.strip_prefix(root).ok()?.to_owned(), id))
        })
        .collect();
    let mut defs = HashMap::new();
    let mut work = Vec::new();
    let mut count = 0;
    for (i, source) in sources.iter().enumerate() {
        if source.path.extension().and_then(|s| s.to_str()) != Some("rs") {
            continue;
        }
        let path = root.join(&source.path);
        if roots
            .iter()
            .find(|r| path.starts_with(r))
            .map(PathBuf::as_path)
            != Some(workspace)
        {
            continue;
        }
        let Some(&file_id) = ids.get(&source.path) else {
            eprintln!("unloaded {}", source.path.display());
            continue;
        };
        count += 1;
        let text = analysis.file_text(file_id)?;
        let mut start = 0;
        let lines: Vec<_> = text
            .split('\n')
            .map(|s| {
                let p = start;
                start += s.len() + 1;
                (p, s)
            })
            .collect();
        for &(l, c) in &source.defs {
            if let Some(pos) = offset(&lines, l, c) {
                defs.insert((file_id, pos), (i, l, c));
            }
        }
        for &(l, c) in &source.calls {
            if let Some(pos) = offset(&lines, l, c) {
                work.push((
                    FilePosition {
                        file_id,
                        offset: pos,
                    },
                    (i, l, c),
                ));
            }
        }
    }
    eprintln!(
        "{} loaded={count} defs={} queries={} load={:?}",
        workspace.display(),
        defs.len(),
        work.len(),
        start.elapsed()
    );
    ensure!(count > 0, "no Rust sources loaded");
    let cfg = GotoDefinitionConfig {
        ra_fixture: RaFixtureConfig::default(),
    };
    let before = resolved.len();
    for (pos, site) in work {
        let Some(info) = analysis.goto_definition(pos, &cfg)? else {
            continue;
        };
        let [target] = info.info.as_slice() else {
            continue;
        };
        if let Some(&dest) = defs.get(&(target.file_id, target.focus_or_full_range().start())) {
            resolved.insert(site, dest);
        }
    }
    eprintln!(
        "native={} elapsed={:?}",
        resolved.len() - before,
        start.elapsed()
    );
    Ok(())
}

/// Resolve only supplied sites. The caller owns Syntax and graph publication.
pub fn resolve(
    root: &Path,
    roots: &[PathBuf],
    sources: &[Source],
) -> Result<HashMap<Point, Point>> {
    let mut resolved = HashMap::new();
    for workspace in roots.iter().rev() {
        analyze(root, workspace, roots, sources, &mut resolved)?;
    }
    Ok(resolved)
}
