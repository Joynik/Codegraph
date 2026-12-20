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
        if !args.saved(lang) || !crate::profiles::policy(lang).workspace_members {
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
        let _ = root;
        match lang {
            #[cfg(feature = "rust")]
            "rust" => Self(codegraph_rust_project::membership::members(root).unwrap_or_default()),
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
