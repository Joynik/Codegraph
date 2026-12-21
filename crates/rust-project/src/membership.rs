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
    use std::{
        io::{Read, Seek},
        process::Stdio,
        time::Duration,
    };
    let mut file = tempfile::tempfile().ok()?;
    let mut command = std::process::Command::new("cargo");
    command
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
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .stdout(file.try_clone().ok()?);
    const LIMIT: u64 = 32 * 1024 * 1024;
    let status = codegraph_native_client::process::run(
        &mut command,
        Duration::from_secs(30),
        Duration::from_millis(10),
        || Ok(file.metadata()?.len() <= LIMIT),
    )
    .ok()?;
    if !status.success() {
        return None;
    }
    file.rewind().ok()?;
    let mut bytes = Vec::new();
    file.take(LIMIT).read_to_end(&mut bytes).ok()?;
    let metadata: Value = serde_json::from_slice(&bytes).ok()?;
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
