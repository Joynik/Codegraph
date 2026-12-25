//! Revisit only unresolved calls in explicitly guarded code. Never replace
//! an active target, load another workspace, or execute a build script.
use super::*;
use ra_ap_ide_db::base_db::{all_crates, salsa::Setter};
use ra_ap_intern::Symbol;
use ra_ap_syntax::TextRange;
use std::collections::HashSet;

#[derive(Default)]
pub(super) struct Guards {
    outside: HashSet<Point>,
    ranges: HashMap<usize, Vec<(TextRange, CfgAtom)>>,
    modules: HashMap<PathBuf, Vec<CfgAtom>>,
}
impl Guards {
    pub fn merge(&mut self, file: Self) {
        self.ranges.extend(file.ranges);
        for (path, atoms) in file.modules {
            self.modules.entry(path).or_default().extend(atoms);
        }
    }

    pub fn exclude(&mut self, site: Point) {
        if self.ranges.contains_key(&site.0) {
            self.outside.insert(site);
        }
    }

    pub fn collect(&mut self, i: usize, path: &Path, file: &ra_ap_syntax::SourceFile) {
        for attr in file.syntax().descendants().filter_map(ast::Attr::cast) {
            let Some(ast::Meta::CfgMeta(meta)) = attr.meta() else {
                continue;
            };
            let Some(pred) = meta.cfg_predicate() else {
                continue;
            };
            let ra_ap_cfg::CfgExpr::Atom(atom) = ra_ap_cfg::CfgExpr::parse_from_ast(pred) else {
                continue;
            };
            if profile(&atom).is_none() {
                continue;
            }
            let Some(parent) = attr.syntax().parent() else {
                continue;
            };
            self.ranges
                .entry(i)
                .or_default()
                .push((parent.text_range(), atom.clone()));
            if let Some(m) = ast::Module::cast(parent)
                && m.item_list().is_none()
                && let Some(name) = m.name()
                && let Some(dir) = path.parent()
            {
                let mut base = dir.to_owned();
                if !matches!(
                    path.file_stem().and_then(|s| s.to_str()),
                    Some("main" | "lib" | "mod")
                ) {
                    base = path.with_extension("");
                }
                for outer in m
                    .syntax()
                    .ancestors()
                    .skip(1)
                    .filter_map(ast::Module::cast)
                    .collect::<Vec<_>>()
                    .into_iter()
                    .rev()
                {
                    if let Some(id) = outer.name() {
                        base.push(id.text());
                    }
                }
                self.modules
                    .entry(base.join(name.text()))
                    .or_default()
                    .push(atom);
            }
        }
    }
    // Classify inherited guards before collecting outside calls. A guarded
    // module in one crate must not retain sites from every other crate.
    pub fn prepare(&mut self, files: &[(PathBuf, ra_ap_ide::FileId)]) {
        for (i, (path, _)) in files.iter().enumerate() {
            let stem = path.with_extension("");
            for dir in stem.ancestors() {
                for atom in self.modules.get(dir).into_iter().flatten() {
                    self.ranges
                        .entry(i)
                        .or_default()
                        .push((TextRange::new(0.into(), u32::MAX.into()), atom.clone()));
                }
            }
        }
        self.modules = HashMap::new();
    }
    pub fn resolve(
        &mut self,
        host: &mut AnalysisHost,
        ws: &mut codegraph_api::NativeWorkspace,
        work: &[Work],
        defs: &Defs,
        files: &[(PathBuf, ra_ap_ide::FileId)],
        pool: &rayon::ThreadPool,
    ) -> Result<()> {
        if self.ranges.is_empty() || ws.sites.len() != work.len() {
            return Ok(());
        }
        let local: HashSet<_> = files.iter().map(|v| v.1).collect();
        let external: HashSet<_> = ws.external.iter().map(|v| v.0).collect();
        let db = host.raw_database_mut();
        let original: Vec<_> = all_crates(db)
            .iter()
            .copied()
            .filter(|k| local.contains(&k.data(db).root_file_id))
            .map(|k| (k, k.cfg_options(db).clone()))
            .collect();
        for kind in [0, 1, 2, 3] {
            let mut selected = vec![];
            let mut slots = vec![];
            let mut features = HashSet::new();
            for (idx, w) in work.iter().enumerate() {
                if ws.sites[idx].2.is_some()
                    || external.contains(&ws.sites[idx].1)
                    || self.outside.contains(&ws.sites[idx].1)
                {
                    continue;
                }
                let Some(ranges) = self.ranges.get(&ws.sites[idx].1.0) else {
                    continue;
                };
                let mut guard = 0;
                let mut covered = false;
                for (range, atom) in ranges {
                    if range.contains(w.pos.offset) {
                        covered = true;
                        guard = guard.max(profile(atom).unwrap_or(0));
                        if guard == 0 {
                            features.insert(atom.clone());
                        }
                    }
                }
                if covered && guard == kind {
                    selected.push(*w);
                    slots.push(idx);
                }
            }
            if selected.is_empty() {
                continue;
            }
            let mut changed = false;
            for (k, base) in &original {
                let mut cfg = base.clone();
                if let Some(possible) = &k.extra_data(db).potential_cfg_options {
                    cfg.extend(features.iter().filter(|a| possible.check_atom(a)).cloned());
                }
                if kind != 0 {
                    let os = ["", "windows", "linux", "macos"][kind];
                    let family = if kind == 1 { "windows" } else { "unix" };
                    let mut disable = vec![CfgAtom::Flag(Symbol::intern(if kind == 1 {
                        "unix"
                    } else {
                        "windows"
                    }))];
                    let mut enable = vec![CfgAtom::Flag(Symbol::intern(family))];
                    for (key, val) in [("target_os", os), ("target_family", family)] {
                        disable.extend(cfg.get_cfg_values(key).filter(|s| s.as_str() != val).map(
                            |s| CfgAtom::KeyValue {
                                key: Symbol::intern(key),
                                value: s.clone(),
                            },
                        ));
                        enable.push(CfgAtom::KeyValue {
                            key: Symbol::intern(key),
                            value: Symbol::intern(val),
                        });
                    }
                    cfg.apply_diff(CfgDiff::new(enable, disable));
                }
                if k.cfg_options(db) != &cfg {
                    k.set_cfg_options(db).to(cfg);
                    changed = true;
                }
            }
            if !changed {
                continue;
            }
            let groups: Vec<_> = selected
                .chunk_by(|a, b| a.pos.file_id == b.pos.file_id)
                .collect();
            let snapshot = db.clone();
            let results =
                pool.install(|| resolve_groups(snapshot, &groups, defs, &HashMap::new()))?;
            for (idx, to) in slots.into_iter().zip(results) {
                if let Some(Target::Local(point)) = to {
                    ws.conditional.push(ws.sites[idx].1);
                    ws.sites[idx].2 = Some(point);
                }
            }
        }
        Ok(())
    }
}
fn profile(atom: &CfgAtom) -> Option<usize> {
    match atom {
        CfgAtom::Flag(name) if name.as_str() == "windows" => Some(1),
        CfgAtom::KeyValue { key, .. } if *key == sym::feature => Some(0),
        CfgAtom::KeyValue { key, value } if key.as_str() == "target_os" => match value.as_str() {
            "windows" => Some(1),
            "linux" => Some(2),
            "macos" => Some(3),
            _ => None,
        },
        _ => None,
    }
}
