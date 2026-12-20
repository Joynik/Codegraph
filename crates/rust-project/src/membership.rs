use serde_json::Value;
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
};
pub fn members(root: &Path) -> Option<HashSet<PathBuf>> {
    let manifest = root.join("Cargo.toml");
    let text = codegraph_project::source::read(root, &manifest).ok()?;
    let parsed: toml::Table = toml::from_str(&text).ok()?;
    parsed.get("workspace")?;
    let output = std::process::Command::new("cargo")
        .args([
            "metadata",
            "--format-version",
            "1",
            "--offline",
            "--locked",
            "--no-deps",
            "--manifest-path",
        ])
        .arg(&manifest)
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let metadata: Value = serde_json::from_slice(&output.stdout).ok()?;
    if Path::new(metadata["workspace_root"].as_str()?) != root {
        return None;
    }
    let ids: HashSet<_> = metadata["workspace_members"]
        .as_array()?
        .iter()
        .filter_map(Value::as_str)
        .collect();
    let mut members = HashSet::new();
    for pkg in metadata["packages"].as_array()? {
        let dir = Path::new(pkg["manifest_path"].as_str()?).parent()?;
        if dir.starts_with(root) && ids.contains(pkg["id"].as_str()?) {
            members.insert(dir.to_owned());
        }
    }
    Some(members)
}
