//! Read only target identity from Cargo. Never invoke Cargo or build scripts.
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

use codegraph_model::cargo::Dependency;
pub use codegraph_model::cargo::Package;
fn dependencies(table: Option<&toml::Value>) -> BTreeMap<String, Dependency> {
    table
        .and_then(toml::Value::as_table)
        .into_iter()
        .flatten()
        .filter_map(|(key, value)| {
            let inherited = value.get("workspace").and_then(toml::Value::as_bool) == Some(true);
            let path = value
                .get("path")
                .and_then(toml::Value::as_str)
                .map(PathBuf::from);
            let package = value
                .get("package")
                .and_then(toml::Value::as_str)
                .unwrap_or(key)
                .to_owned();
            (inherited || path.is_some()).then(|| {
                (
                    key.clone(),
                    Dependency {
                        package,
                        path,
                        inherited,
                    },
                )
            })
        })
        .collect()
}
pub trait Manifest: Sized {
    fn read(path: &Path) -> Option<Self>;
    fn automatic(&self, path: &Path) -> (bool, bool);
}
impl Manifest for Package {
    fn read(path: &Path) -> Option<Self> {
        let text = codegraph_project::source::read(path.parent()?, path).ok()?;
        let manifest: toml::Value = toml::from_str(&text).ok()?;
        let workspace = manifest
            .get("workspace")
            .map(|w| dependencies(w.get("dependencies")));
        let Some(pkg) = manifest.get("package") else {
            return workspace.map(|deps| Self {
                workspace: Some(deps),
                ..Self::default()
            });
        };
        let name = pkg.get("name")?.as_str()?;
        let enabled = |key: &str| pkg.get(key).and_then(|x| x.as_bool()).unwrap_or(true);
        let lib = manifest.get("lib");
        let library = (lib.is_some() || enabled("autolib")).then(|| {
            let field = |key: &str| lib?.get(key)?.as_str();
            (
                field("name").unwrap_or(name).replace('-', "_"),
                PathBuf::from(field("path").unwrap_or("src/lib.rs")),
            )
        });
        let targets = |kinds: &[&str]| {
            kinds
                .iter()
                .filter_map(|&k| manifest.get(k)?.as_array())
                .flatten()
                .filter_map(|t| Some(PathBuf::from(t.get("path")?.as_str()?)))
                .collect()
        };
        let dev_roots = targets(&["test", "bench", "example"]);
        let roots = targets(&["bin"]);
        let mut features = BTreeMap::new();
        if let Some(table) = manifest.get("features").and_then(|v| v.as_table()) {
            features.extend(table.keys().map(|k| (k.clone(), false)));
            let mut todo = vec!["default"];
            while let Some(name) = todo.pop() {
                let Some(active) = features.get_mut(name) else {
                    continue;
                };
                if std::mem::replace(active, true) {
                    continue;
                }
                todo.extend(table[name].as_array()?.iter().filter_map(|v| v.as_str()));
            }
        }
        Some(Self {
            name: name.to_owned(),
            direct_packages: manifest
                .get("dependencies")
                .and_then(toml::Value::as_table)
                .into_iter()
                .flatten()
                .map(|(k, v)| {
                    v.get("package")
                        .and_then(toml::Value::as_str)
                        .unwrap_or(k)
                        .to_owned()
                })
                .collect(),
            dependencies: dependencies(manifest.get("dependencies")),
            development: dependencies(manifest.get("dev-dependencies")),
            dev_roots,
            examples: enabled("autoexamples"),
            benches: enabled("autobenches"),
            workspace,
            features,
            library,
            roots,
            bins: enabled("autobins"),
            tests: enabled("autotests"),
        })
    }
    fn automatic(&self, path: &Path) -> (bool, bool) {
        let direct = |dir: &str| {
            path.strip_prefix(dir).is_ok_and(|p| {
                p.components().count() == 1 || p.components().count() == 2 && p.ends_with("main.rs")
            })
        };
        (
            self.bins && (path == Path::new("src/main.rs") || direct("src/bin")),
            self.tests && direct("tests")
                || self.benches && direct("benches")
                || self.examples && direct("examples"),
        )
    }
}

pub mod membership;
