//! Resolve package boundaries once per discovery pass. Adapters return only
//! members verified by the build system, never all descendants of a directory.
use super::*;
#[derive(Default)]
pub(crate) struct Discovery {
    groups: std::collections::HashMap<Workspace, Membership>,
}
#[derive(Default)]
pub(crate) struct Membership(HashSet<PathBuf>);

impl Discovery {
    pub(crate) fn owner(&mut self, base: &Path, file: &Path, lang: &str, args: &Args) -> PathBuf {
        self.resolve(
            base,
            nearest(file.parent().unwrap_or(base), base, lang, true),
            args,
        )
        .0
    }
    pub(super) fn resolve(&mut self, base: &Path, package: Workspace, args: &Args) -> Workspace {
        let (dir, lang) = &package;
        if !args.saved(lang) || lang != "rust" {
            return package;
        }
        for ancestor in dir.ancestors().skip(1).take_while(|p| p.starts_with(base)) {
            let group = (ancestor.to_owned(), lang.clone());
            let members = self
                .groups
                .entry(group.clone())
                .or_insert_with(|| Membership::load(ancestor, lang));
            if members.0.contains(dir) {
                return group;
            }
        }
        package
    }
}

impl Membership {
    pub(crate) fn load(root: &Path, lang: &str) -> Self {
        match lang {
            "rust" => cargo_members(root).unwrap_or_default(),
            _ => Self::default(),
        }
    }
    pub(crate) fn owns(&self, root: &Path, file: &Path, lang: &str) -> bool {
        if !file.starts_with(root) {
            return false;
        }
        let (package, _) = nearest(file.parent().unwrap_or(root), root, lang, true);
        package == root || self.0.contains(&package)
    }
}
fn cargo_members(root: &Path) -> Option<Membership> {
    let manifest = root.join("Cargo.toml");
    let text = codegraph::source::read(root, &manifest).ok()?;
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
    Some(Membership(members))
}
