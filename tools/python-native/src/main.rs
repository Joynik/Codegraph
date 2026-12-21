//! Standalone graph provider. The parent supplies paths, never Python syntax or LSP data.
use anyhow::{Context, Result, ensure};
use codegraph_api::{GRAPH_PROTOCOL, NativeDefinition, NativeGraph, NativeWorkspace, Point};
use ruff_db::{
    files::system_path_to_file,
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

fn analyze(root: &Path, files: Vec<PathBuf>) -> Result<NativeGraph> {
    let base = SystemPath::from_std_path(root).context("non UTF-8 root")?;
    let system = OsSystem::new(base);
    let metadata = ProjectMetadata::discover(base, &system)?;
    let db = ProjectDatabase::fallible(metadata, system)?;
    let mut ws = NativeWorkspace {
        files,
        ..Default::default()
    };
    let mut defs = HashMap::new();
    let mut calls = BTreeMap::new();
    for (id, path) in ws.files.iter().enumerate() {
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
        let text = source_text(&db, source);
        ensure!(text.read_error().is_none(), "unreadable Python source");
        let lines = Lines::new(id, text.as_str());
        let file = db.program_file(source);
        let parsed = parsed_module(&db, file.python_file(&db)).load(&db);
        if !parsed.errors().is_empty() {
            ws.partial_files.push(id);
        }
        for (offset, def) in definitions(&db, file, &lines) {
            defs.insert((source, offset), def.at);
            for call in outgoing_calls(&db, file, offset) {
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
            ws.definitions.push(def);
        }
    }
    // Resolve only unambiguous destinations inside the requested project.
    for (site, call) in calls {
        if let Some((caller, target)) = call
            && let Some(&to) = defs.get(&target)
        {
            ws.sites.push((caller, site, Some(to)));
        }
    }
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
