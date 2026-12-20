use codegraph_project::language;
use std::{
    fs,
    hash::{Hash, Hasher},
    path::{Path, PathBuf},
};
use xxhash_rust::xxh3::Xxh3;
pub fn setup(
    program: &str,
    command: &mut std::process::Command,
) -> anyhow::Result<Option<tempfile::TempDir>> {
    // ty extracts vendored stubs to its cache. Sandboxes may allow reads
    // but silently lose external definitions when extraction fails.
    let mut ty_cache = None;
    if Path::new(program).file_name().is_some_and(|s| s == "ty") {
        let normal = std::env::var_os("XDG_CACHE_HOME")
            .map(std::path::PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| Path::new(&h).join(".cache")));
        if normal.is_none_or(|dir| {
            let path = dir.join("ty/vendored");
            let parent = path.ancestors().find(|p| p.is_dir()).unwrap_or(&dir);
            tempfile::tempfile_in(parent).is_err()
        }) {
            let tmp = tempfile::Builder::new().prefix("codegraph-ty-").tempdir()?;
            command.env("XDG_CACHE_HOME", tmp.path());
            ty_cache = Some(tmp);
        }
    }
    Ok(ty_cache)
}
pub fn python_inputs(root: &Path) -> u64 {
    python_dependencies(root, &[])
}
pub fn python_modules(graph: &codegraph_core::graph::Graph) -> Vec<PathBuf> {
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

pub fn policy() -> codegraph_server_policy::Policy {
    codegraph_server_policy::Policy {
        watch_input: Some(|relative| {
            relative.ends_with(".venv/pyvenv.cfg")
                || relative.ends_with(".python-version")
                || relative
                    .components()
                    .any(|c| c.as_os_str() == "site-packages")
                    && relative.components().any(|c| c.as_os_str() == ".venv")
        }),
        probe_resolved: true,
        supplement_aliases: true,
        poll_ms: Some(750),
        dependency_key: Some(python_dependencies),
        environment: true,
        default_command: &["ty", "server"],
        ..Default::default()
    }
}

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
