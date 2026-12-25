//! Standalone graph provider. The parent supplies paths, never Python syntax or LSP data.
use anyhow::{Context, Result, ensure};
use codegraph_api::{GRAPH_PROTOCOL, NativeDefinition, NativeGraph, NativeWorkspace, Point};
use ruff_db::{
    files::{File, system_path_to_file},
    parsed::parsed_module,
    source::source_text,
    system::{OsSystem, SystemPath},
};
use ruff_text_size::{TextRange, TextSize};
use std::{
    collections::{BTreeMap, HashMap},
    io::{self, Write},
    path::{Component, Path, PathBuf},
};
use ty_ide::{SymbolKind, document_symbols, outgoing_calls};
use ty_project::{ProjectDatabase, ProjectMetadata, SemanticDb as _};
use ty_python_core::ProgramFile;

mod recovery;

struct Lines<'a> {
    file: usize,
    text: &'a str,
    offsets: Vec<usize>,
}

impl<'a> Lines<'a> {
    fn new(file: usize, text: &'a str) -> Self {
        let mut offsets = vec![0];
        offsets.extend(text.match_indices('\n').map(|(i, _)| i + 1));
        Self {
            file,
            text,
            offsets,
        }
    }
    fn point(&self, offset: TextSize) -> Point {
        let pos = usize::from(offset);
        let line = self.offsets.partition_point(|&v| v <= pos);
        (
            self.file,
            line,
            self.text[self.offsets[line - 1]..pos].chars().count() + 1,
        )
    }
}

fn definitions(
    db: &ProjectDatabase,
    file: ProgramFile<'_>,
    lines: &Lines<'_>,
) -> Vec<(TextSize, NativeDefinition)> {
    let mut result = Vec::new();
    let mut parents: Vec<(TextRange, String)> = Vec::new();
    for (_, sym) in document_symbols(db, file).iter() {
        if sym.imported_from.is_some()
            || !matches!(
                sym.kind,
                SymbolKind::Function
                    | SymbolKind::Method
                    | SymbolKind::Constructor
                    | SymbolKind::Property
                    | SymbolKind::Class
            )
        {
            continue;
        }
        while parents
            .last()
            .is_some_and(|(r, _)| !r.contains_range(sym.full_range))
        {
            parents.pop();
        }
        let name = sym.name.into_owned();
        if sym.kind != SymbolKind::Class {
            let start = sym.name_range.start();
            result.push((
                start,
                NativeDefinition {
                    at: lines.point(start),
                    name: name.clone(),
                    owner: parents.last().map(|(_, n)| n.clone()).unwrap_or_default(),
                    end: lines.point(sym.full_range.end()).1,
                    test: false,
                },
            ));
        }
        parents.push((sym.full_range, name));
    }
    result
}

type Key = (File, TextSize);
#[derive(Default)]
struct Batch {
    definitions: Vec<(Key, NativeDefinition)>,
    pending: Vec<(Point, (Point, Key))>,
    partial_files: Vec<usize>,
    classes: recovery::Classes,
}

fn inspect(db: &ProjectDatabase, sources: &[File], first: usize) -> Result<Batch> {
    let mut batch = Batch::default();
    for (index, &source) in sources.iter().enumerate() {
        let id = first + index;
        let text = source_text(db, source);
        ensure!(text.read_error().is_none(), "unreadable Python source");
        let lines = Lines::new(id, text.as_str());
        let file = db.program_file(source);
        let parsed = parsed_module(db, file.python_file(db)).load_then_clear_on_drop(db);
        batch.classes.index(db, file);
        // Sites cannot conflict across files. Keep only one file's ambiguity map.
        let mut calls = BTreeMap::new();
        if !parsed.errors().is_empty() {
            batch.partial_files.push(id);
        }
        for (offset, def) in definitions(db, file, &lines) {
            for call in outgoing_calls(db, file, offset) {
                let target = (call.to.file, call.to.selection_range.start());
                for range in call.from_ranges {
                    let site = lines.point(range.start());
                    // Declaration decorators can precede the definition and belong to the outer scope.
                    if site.1 < def.at.1 || site.1 > def.end {
                        continue;
                    }
                    let candidate = (def.at, target);
                    calls
                        .entry(site)
                        .and_modify(|old| {
                            if *old != Some(candidate) {
                                *old = None
                            }
                        })
                        .or_insert(Some(candidate));
                }
            }
            batch.definitions.push(((source, offset), def));
        }
        batch.pending.extend(
            calls
                .into_iter()
                .filter_map(|(site, call)| Some((site, call?))),
        );
    }
    Ok(batch)
}

fn analyze(root: &Path, files: Vec<PathBuf>) -> Result<NativeGraph> {
    let threads = std::env::var("RAYON_NUM_THREADS")
        .ok()
        .and_then(|value| value.parse::<usize>().ok())
        .unwrap_or(3)
        .clamp(1, 64);
    let workers = threads.min(files.len() / 64).max(1);
    analyze_with_threads(root, files, workers)
}

fn analyze_with_threads(root: &Path, files: Vec<PathBuf>, threads: usize) -> Result<NativeGraph> {
    let base = SystemPath::from_std_path(root).context("non UTF-8 root")?;
    let system = OsSystem::new(base);
    let metadata = ProjectMetadata::discover(base, &system)?;
    let db = ProjectDatabase::fallible(metadata, system)?;
    let mut ws = NativeWorkspace {
        files,
        ..Default::default()
    };
    let mut sources = Vec::with_capacity(ws.files.len());
    for path in &ws.files {
        ensure!(
            path.components().all(|c| matches!(c, Component::Normal(_)))
                && matches!(
                    path.extension().and_then(|s| s.to_str()),
                    Some("py" | "pyi")
                ),
            "invalid Python input"
        );
        let full = root.join(path);
        let source = system_path_to_file(
            &db,
            SystemPath::from_std_path(&full).context("non UTF-8 path")?,
        )?;
        sources.push(source);
    }
    // Clones share ty queries. Merge chunks in input order before resolving
    // cross-file references, independent of which worker finished first.
    let batches = if threads == 1 {
        vec![inspect(&db, &sources, 0)?]
    } else {
        std::thread::scope(|scope| -> Result<Vec<Batch>> {
            let size = sources.len().div_ceil(threads);
            let mut jobs = Vec::new();
            for (i, chunk) in sources.chunks(size).enumerate() {
                let db = db.clone();
                jobs.push(
                    std::thread::Builder::new()
                        .stack_size(12 << 20)
                        .spawn_scoped(scope, move || inspect(&db, chunk, i * size))?,
                );
            }
            jobs.into_iter()
                .map(|job| {
                    job.join()
                        .map_err(|_| anyhow::anyhow!("Python analysis worker failed"))?
                })
                .collect()
        })?
    };
    let mut defs = HashMap::new();
    let mut classes = recovery::Classes::default();
    let mut pending = Vec::with_capacity(batches.len());
    for batch in batches {
        classes.merge(batch.classes);
        ws.partial_files.extend(batch.partial_files);
        for (key, def) in batch.definitions {
            defs.insert(key, def.at);
            ws.definitions.push(def);
        }
        pending.push(batch.pending);
    }
    // Resolve only unambiguous destinations inside the requested project.
    ws.sites
        .try_reserve_exact(pending.iter().map(Vec::len).sum())?;
    for (site, (caller, target)) in pending.into_iter().flatten() {
        if let Some(&to) = defs.get(&target) {
            ws.sites.push((caller, site, Some(to)));
        }
    }
    recovery::resolve(&db, &sources, &defs, classes, &mut ws);
    Ok(NativeGraph {
        version: GRAPH_PROTOCOL,
        language: "python".into(),
        workspaces: vec![ws],
    })
}

fn main() -> Result<()> {
    let mut args = std::env::args_os().skip(1);
    ensure!(
        args.next().as_deref() == Some("--graph".as_ref()),
        "expected --graph"
    );
    let root = PathBuf::from(args.next().context("missing root")?).canonicalize()?;
    let graph = analyze(&root, serde_json::from_reader(io::stdin().lock())?)?;
    let mut output = io::BufWriter::new(io::stdout().lock());
    serde_json::to_writer(&mut output, &graph)?;
    output.flush()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    #[test]
    fn parallel_batches_preserve_cross_file_calls_overrides_and_errors() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let base = dir.path().canonicalize()?;
        fs::write(
            base.join("api.py"),
            "class Base:\n    def f(self): pass\n    def call(self): self.f()\n",
        )?;
        fs::write(base.join("shim.py"), "from api import Base\n")?;
        fs::write(
            base.join("app.py"),
            "from shim import Base\nclass Child(Base):\n    def f(self): pass\ndef run(): Base().call()\n",
        )?;
        fs::write(base.join("broken.py"), "def bad(:\n")?;
        let files: Vec<_> = ["api.py", "shim.py", "app.py", "broken.py"]
            .map(PathBuf::from)
            .into();
        let serial = analyze_with_threads(&base, files.clone(), 1)?;
        let parallel = analyze_with_threads(&base, files, 2)?;
        assert!(!serial.workspaces[0].sites.is_empty());
        assert_eq!(serial.workspaces[0].partial_files, [3]);
        assert_eq!(serde_json::to_vec(&serial)?, serde_json::to_vec(&parallel)?);
        Ok(())
    }

    #[test]
    fn resolves_imports_aliases_methods_and_unicode() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let base = dir.path().canonicalize()?;
        fs::write(
            base.join("libx.py"),
            "def target(): pass\nclass Service:\n    def call(self): target()\n",
        )?;
        fs::write(
            base.join("app.py"),
            "from libx import Service, target\nasync def run():\n    alias = target\n    x = 'λ'; alias()\n    Service().call()\n",
        )?;
        fs::write(base.join("ignored.py"), "def ignored(): pass\n")?;
        let g = analyze(&base, vec!["app.py".into(), "libx.py".into()])?;
        let w = &g.workspaces[0];
        assert!(!w.partial);
        assert_eq!(w.definitions.len(), 3);
        assert!(
            w.definitions
                .iter()
                .any(|d| d.owner == "Service" && d.name == "call")
        );
        assert!(w.sites.contains(&((0, 2, 11), (0, 4, 14), Some((1, 1, 5)))));
        assert!(w.sites.contains(&((0, 2, 11), (0, 5, 15), Some((1, 3, 9)))));
        assert_eq!(w.sites.len(), 3);
        Ok(())
    }
    #[test]
    fn rejects_escape_and_marks_parse_errors() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let base = dir.path().canonicalize()?;
        assert!(analyze(&base, vec!["../outside.py".into()]).is_err());
        fs::write(base.join("broken.py"), "def bad(:\n")?;
        fs::write(base.join("valid.py"), "def ok(): pass\n")?;
        let graph = analyze(&base, vec!["valid.py".into(), "broken.py".into()])?;
        assert!(!graph.workspaces[0].partial);
        assert_eq!(graph.workspaces[0].partial_files, [1]);
        Ok(())
    }
}

#[cfg(test)]
mod recovery_tests {
    use super::*;
    fn graph(text: &str) -> Result<NativeWorkspace> {
        let dir = tempfile::tempdir()?;
        let base = dir.path().canonicalize()?;
        std::fs::write(base.join("sample.py"), text)?;
        Ok(analyze(&base, vec!["sample.py".into()])?
            .workspaces
            .remove(0))
    }
    #[test]
    fn nested_class_executes_in_outer_function() -> Result<()> {
        let w = graph(
            "def build(): pass\ndef outer():\n    class Item:\n        value = build()\n        def nested(self): build()\n",
        )?;
        assert!(w.sites.contains(&((0, 2, 5), (0, 4, 17), Some((0, 1, 5)))));
        assert!(w.sites.contains(&((0, 5, 13), (0, 5, 27), Some((0, 1, 5)))));
        Ok(())
    }
    #[test]
    fn cached_function_is_a_project_target() -> Result<()> {
        let w = graph(
            "from functools import cache as memo\n@memo\ndef cached(): return 1\ndef f(): return cached()\n",
        )?;
        assert!(w.sites.contains(&((0, 4, 5), (0, 4, 17), Some((0, 3, 5)))));
        Ok(())
    }
    #[test]
    fn shadowed_names_do_not_become_methods() -> Result<()> {
        let w = graph(
            "def run(): pass\nclass A:\n    def set(self,run):\n        run()\n        return set()\n",
        )?;
        assert!(w.sites.is_empty());
        Ok(())
    }

    #[test]
    fn function_arguments_are_candidates() -> Result<()> {
        let w = graph("def task(): pass\ndef consume(f): pass\ndef caller(): consume(task)\n")?;
        assert_eq!(w.callbacks, [(0, 3, 23)]);
        assert!(w.sites.contains(&((0, 3, 5), (0, 3, 15), Some((0, 2, 5)))));
        Ok(())
    }

    #[test]
    fn inherited_cached_factory_method() -> Result<()> {
        let w = graph(
            "from functools import lru_cache\nclass Parent:\n    @lru_cache()\n    def run(self): return 1\nclass Child(Parent):\n    def call(self): return super().run()\ndef make(): return Child()\ndef f(): return make().run()\n",
        )?;
        for line in [6, 8] {
            assert!(
                w.sites
                    .iter()
                    .any(|(_, site, t)| site.1 == line && *t == Some((0, 4, 9)))
            );
        }
        Ok(())
    }

    #[test]
    fn unknown_switch_is_conditional() -> Result<()> {
        let w = graph(
            "import os\nif os.getenv('MODE'):\n    from os import getcwd as choose\nelse:\n    def choose(): return '.'\ndef f(): return choose()\n",
        )?;
        assert_eq!(w.conditional, [(0, 6, 17)]);
        Ok(())
    }

    #[test]
    fn version_specific_definition() -> Result<()> {
        let w = graph(
            "import sys\nif sys.version_info >= (3, 0):\n    def select(): pass\nelse:\n    def select(): pass\ndef f(): select()\n",
        )?;
        assert_eq!(w.sites, [((0, 6, 5), (0, 6, 10), Some((0, 3, 9)))]);
        Ok(())
    }

    #[test]
    fn a_property_value_is_not_a_callback() -> Result<()> {
        let w = graph(
            "class A:\n    @property\n    def label(self): return 'text'\n    def log(self): print(self.label)\n",
        )?;
        assert!(w.callbacks.is_empty());
        Ok(())
    }
    #[test]
    fn coroutine_does_not_expose_its_result_methods() -> Result<()> {
        let w = graph(
            "class Result:\n    def done(self): pass\nasync def factory(): return Result()\ndef incorrect(): factory().done()\nasync def correct(): (await factory()).done()\n",
        )?;
        assert!(
            !w.sites
                .iter()
                .any(|(_, site, t)| site.1 == 4 && *t == Some((0, 2, 9)))
        );
        assert!(
            w.sites
                .iter()
                .any(|(_, site, t)| site.1 == 5 && *t == Some((0, 2, 9)))
        );
        Ok(())
    }
    #[test]
    fn reassigned_self_does_not_bind_to_the_enclosing_class() -> Result<()> {
        let w = graph(
            "class A:\n    def done(self): pass\n    def log(self):\n        self = None\n        self.done()\n",
        )?;
        assert!(w.sites.is_empty());
        Ok(())
    }

    #[test]
    fn overridden_class_defaults_are_conditional() -> Result<()> {
        let w = graph(
            "def base(): pass\ndef custom(): pass\nclass Base:\n    handler = staticmethod(base)\n    def run(self): self.handler()\nclass Child(Base):\n    handler = staticmethod(custom)\n",
        )?;
        assert!(w.conditional.iter().any(|s| s.1 == 5));
        Ok(())
    }
    #[test]
    fn alternatives_are_not_definite_calls() -> Result<()> {
        let w = graph(
            "def a(): pass\ndef b(): pass\ndef f(flag):\n    pick = a if flag else b\n    pick()\n    for task in (a, b): task()\n",
        )?;
        for line in [5, 6] {
            assert!(w.conditional.iter().any(|s| s.1 == line));
            assert_eq!(w.sites.iter().filter(|s| s.1.1 == line).count(), 2);
        }
        Ok(())
    }
    #[test]
    fn nonlocal_replacement_in_sibling_branch_is_not_definite() -> Result<()> {
        let w = graph(
            "def factory(check):\n    def inner(flag):\n        nonlocal check\n        if flag:\n            def run(): check()\n            return run\n        else:\n            def check(): pass\n    return inner\n",
        )?;
        assert!(
            !w.sites
                .iter()
                .any(|s| s.1.1 == 5 && !w.conditional.contains(&s.1))
        );
        Ok(())
    }
    #[test]
    fn classmethod_rebinding_preserves_identity() -> Result<()> {
        let w = graph(
            "class Base:\n    def build(cls): pass\n    build = classmethod(build)\nclass Child(Base): pass\ndef run(): Child.build()\n",
        )?;
        assert!(w.sites.iter().any(|s| s.2 == Some((0, 2, 9))));
        assert!(w.conditional.is_empty());
        Ok(())
    }
    #[test]
    fn branch_and_collection_dispatch_follow_reachable_targets() -> Result<()> {
        let w = graph(
            "def a(): pass\ndef b(): pass\ndef use(key):\n    cb = {'left':a, 'right':b}[key]\n    cb()\n    fixed = a if True else b\n    fixed()\n",
        )?;
        assert_eq!(w.sites.iter().filter(|s| s.1.1 == 5).count(), 2);
        assert!(!w.sites.iter().any(|s| s.1.1 == 7 && s.2 == Some((0, 2, 5))));
        Ok(())
    }
    #[test]
    fn injected_attribute_is_not_a_definite_default() -> Result<()> {
        let w = graph(
            "def default(): pass\nclass Service:\n    def __init__(self, callback=default): self.callback=callback\n    def run(self): self.callback()\n",
        )?;
        assert!(
            !w.sites
                .iter()
                .any(|s| s.1.1 == 4 && !w.conditional.contains(&s.1))
        );
        Ok(())
    }
}
