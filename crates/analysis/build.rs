//! Capture local package versions for the current language selection.
//! Workspace packages forward language features by name. Optional local
//! dependencies use explicit dep: entries, including the web collectors.
use std::{collections::BTreeMap, env, fs, path::Path};

fn visit(dir: &Path, versions: &mut BTreeMap<String, String>) {
    let path = dir.join("Cargo.toml");
    let manifest: toml::Table = fs::read_to_string(&path).unwrap().parse().unwrap();
    let pkg = &manifest["package"];
    let name = pkg["name"].as_str().unwrap();
    if versions.contains_key(name) {
        return;
    }
    println!("cargo:rerun-if-changed={}", path.display());
    versions.insert(name.into(), pkg["version"].as_str().unwrap().into());
    for (dep, spec) in manifest["dependencies"].as_table().unwrap() {
        let Some(path) = spec.get("path").and_then(toml::Value::as_str) else {
            continue;
        };
        if spec.get("optional").and_then(toml::Value::as_bool) == Some(true) {
            let feature = format!("dep:{dep}");
            let active = manifest["features"]
                .as_table()
                .unwrap()
                .iter()
                .any(|(lang, items)| {
                    env::var_os(format!("CARGO_FEATURE_{}", lang.to_uppercase())).is_some()
                        && items
                            .as_array()
                            .unwrap()
                            .iter()
                            .any(|v| v.as_str() == Some(&feature))
                });
            if !active {
                continue;
            }
        }
        visit(&dir.join(path).canonicalize().unwrap(), versions);
    }
}
fn main() {
    let mut versions = BTreeMap::new();
    visit(Path::new("."), &mut versions);
    let out = env::var_os("OUT_DIR").unwrap();
    fs::write(
        Path::new(&out).join("versions.rs"),
        format!("&{:?}", versions.into_iter().collect::<Vec<_>>()),
    )
    .unwrap();
}
