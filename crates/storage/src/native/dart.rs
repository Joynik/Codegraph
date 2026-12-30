//! One validated Dart revision per live watcher. Compare complete records,
//! including call flags, before trusting a module from the previous batch.
use super::*;
use codegraph_core::NativeWorkspace;
use std::sync::Mutex;

#[derive(Clone, Default)]
pub struct DartCache(Arc<Mutex<Vec<Entry>>>);

struct Entry {
    input: NativeWorkspace,
    module: Module,
    stamp: u64,
}

impl DartCache {
    pub fn clear(&self) {
        if let Ok(mut cache) = self.0.lock() {
            cache.clear();
        }
    }
}

pub(super) struct Draft {
    cache: DartCache,
    files: Vec<NativeWorkspace>,
    previous: Vec<Entry>,
    reuse: Vec<bool>,
}

impl Draft {
    pub fn prepare(cache: &DartCache, ws: &mut NativeWorkspace) -> Result<Self> {
        let mut previous = std::mem::take(
            &mut *cache
                .0
                .lock()
                .map_err(|_| anyhow::anyhow!("Dart cache unavailable"))?,
        );
        // An ID belongs to this exact ordered inventory only.
        if !previous.iter().map(|e| &e.module.path).eq(&ws.files) {
            previous.clear();
        }
        let mut files = vec![NativeWorkspace::default(); ws.files.len()];
        for d in ws.definitions.drain(..) {
            files
                .get_mut(d.at.0)
                .context("unknown Native file")?
                .definitions
                .push(d);
        }
        for &site in &ws.sites {
            files
                .get_mut(site.1.0)
                .context("unknown Native site")?
                .sites
                .push(site);
        }
        for &p in &ws.callbacks {
            files
                .get_mut(p.0)
                .context("unknown Native callback")?
                .callbacks
                .push(p);
        }
        for &p in &ws.deferred {
            files
                .get_mut(p.0)
                .context("unknown Native deferred call")?
                .deferred
                .push(p);
        }
        let stable: Vec<_> = files
            .iter()
            .zip(&previous)
            .map(|(file, old)| file.definitions == old.input.definitions)
            .collect();
        let reuse: Vec<_> = files
            .iter()
            .enumerate()
            .map(|(i, file)| {
                previous.get(i).is_some_and(|old| {
                    file == &old.input
                        && file
                            .sites
                            .iter()
                            .all(|(_, _, to)| to.is_none_or(|p| stable.get(p.0) == Some(&true)))
                })
            })
            .collect();
        // Reused definitions are already validated and come from the cached module.
        for (file, &skip) in files.iter().zip(&reuse) {
            if !skip {
                ws.definitions.extend_from_slice(&file.definitions);
            }
        }
        ws.sites.retain(|s| !reuse[s.1.0]);
        ws.callbacks.retain(|p| !reuse[p.0]);
        ws.deferred.retain(|p| !reuse[p.0]);
        Ok(Self {
            cache: cache.clone(),
            files,
            previous,
            reuse,
        })
    }

    pub fn reused(&self, id: usize) -> Option<&Module> {
        self.reuse[id].then(|| &self.previous[id].module)
    }

    pub fn valid_source(&self, path: &Path, stamp: u64) -> bool {
        self.previous
            .binary_search_by(|e| e.module.path.as_path().cmp(path))
            .is_ok_and(|i| self.reuse[i] && self.previous[i].stamp == stamp)
    }

    pub fn stage(
        self,
        paths: &[PathBuf],
        modules: &BTreeMap<PathBuf, Module>,
        stamps: &BTreeMap<PathBuf, u64>,
    ) -> Option<impl FnOnce() + use<>> {
        let mut old = self.previous.into_iter();
        let mut next = Vec::with_capacity(paths.len());
        for ((path, input), reuse) in paths.iter().zip(self.files).zip(self.reuse) {
            let previous = old.next();
            let stamp = *stamps.get(path)?;
            if reuse
                && let Some(entry) = previous
                && entry.stamp == stamp
            {
                next.push(entry);
            } else {
                let module = modules.get(path)?;
                next.push(Entry {
                    input,
                    module: module.clone(),
                    stamp,
                });
            }
        }
        Some(move || {
            if let Ok(mut cache) = self.cache.0.lock() {
                *cache = next;
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reuse_requires_matching_inputs_source_and_target_ordinals() {
        let cache = DartCache::default();
        let input: NativeWorkspace = serde_json::from_value(json!({
            "files":["a.dart","b.dart","c.dart"], "partial":false,
            "definitions":[
                {"at":[0,1,6],"name":"a","owner":"","end":1,"test":false},
                {"at":[1,2,6],"name":"b","owner":"","end":2,"test":false}
            ],
            "sites":[[[0,1,6],[0,1,10],[1,2,6]]]
        }))
        .unwrap();
        let modules = input
            .files
            .iter()
            .map(|p| {
                (
                    p.clone(),
                    Module {
                        path: p.clone(),
                        ..Default::default()
                    },
                )
            })
            .collect();
        let stamps = input.files.iter().map(|p| (p.clone(), 42)).collect();
        let warm = || {
            cache.clear();
            let first = Draft::prepare(&cache, &mut input.clone()).unwrap();
            assert_eq!(first.reuse, [false, false, false]);
            first.stage(&input.files, &modules, &stamps).unwrap()();
        };
        warm();
        let mut ws = input.clone();
        let draft = Draft::prepare(&cache, &mut ws).unwrap();
        assert!(draft.valid_source(Path::new("a.dart"), 42));
        assert!(!draft.valid_source(Path::new("a.dart"), 43));
        assert!(ws.sites.is_empty() && ws.definitions.is_empty());
        warm();
        let mut ws = input.clone();
        let mut inserted = ws.definitions[1].clone();
        inserted.at.1 = 1;
        ws.definitions.insert(1, inserted);
        let draft = Draft::prepare(&cache, &mut ws).unwrap();
        assert_eq!(draft.reuse, [false, false, true]);
        assert_eq!(ws.sites, input.sites);
        warm();
        let mut ws = input.clone();
        ws.callbacks.push((0, 1, 10));
        assert_eq!(
            Draft::prepare(&cache, &mut ws).unwrap().reuse,
            [false, true, true]
        );
        warm();
        let mut ws = input.clone();
        ws.files.swap(0, 1);
        assert_eq!(Draft::prepare(&cache, &mut ws).unwrap().reuse, [false; 3]);
        warm();
        let mut ws = input.clone();
        ws.deferred.push((3, 1, 10));
        assert!(Draft::prepare(&cache, &mut ws).is_err());
        assert_eq!(
            Draft::prepare(&cache, &mut input.clone()).unwrap().reuse,
            [false; 3]
        );
    }
}
