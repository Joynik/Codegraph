//! Evaluate project rules and nested gitignore files without running Git.
use super::*;
use ignore::gitignore::{Gitignore, GitignoreBuilder};

#[derive(Default, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Options {
    respect_gitignore: Option<bool>,
    include: Vec<String>,
    exclude: Vec<String>,
}
fn patterns<'a>(root: &Path, lines: impl Iterator<Item = &'a str>) -> Result<Gitignore> {
    let mut b = GitignoreBuilder::new(root);
    for line in lines {
        b.add_line(None, line)?;
    }
    Ok(b.build()?)
}
struct Rules {
    include: Gitignore,
    exclude: Gitignore,
    git: Vec<Gitignore>,
    respect: bool,
}
impl Rules {
    fn walk(
        &mut self,
        dir: &Path,
        f: &mut impl FnMut(&Path) -> Result<()>,
        apps: &mut std::collections::BTreeSet<PathBuf>,
    ) -> Result<()> {
        let depth = self.git.len();
        let path = dir.join(".gitignore");
        if self.respect
            && path.is_file()
            && let Some(m) = source::optional(source::read(dir, &path).and_then(|t| {
                let mut builder = GitignoreBuilder::new(dir);
                for line in t.lines() {
                    source::optional(builder.add_line(None, line));
                }
                Ok(builder.build()?)
            }))
        {
            self.git.push(m)
        }
        let Some(entries) = source::optional(fs::read_dir(dir)) else {
            self.git.truncate(depth);
            return Ok(());
        };
        for e in entries {
            let Some(e) = source::optional(e) else {
                continue;
            };
            if skip(&e.file_name().to_string_lossy()) {
                continue;
            }
            let Some(kind) = source::optional(e.file_type()) else {
                continue;
            };
            let p = e.path();
            if kind.is_symlink() {
                continue;
            }
            let git = self
                .git
                .iter()
                .rev()
                .map(|g| g.matched_path_or_any_parents(&p, kind.is_dir()))
                .find(|m| !m.is_none())
                .is_some_and(|m| m.is_ignore());
            let excluded = git
                || self
                    .exclude
                    .matched_path_or_any_parents(&p, kind.is_dir())
                    .is_ignore();
            if kind.is_dir() {
                if excluded && self.include.is_empty() {
                    continue;
                }
                if e.file_name() == "src-tauri" {
                    apps.insert(dir.to_owned());
                }
                self.walk(&p, f, apps)?;
            } else if kind.is_file()
                && (!excluded
                    || self
                        .include
                        .matched_path_or_any_parents(&p, false)
                        .is_ignore())
            {
                f(&p)?
            }
        }
        self.git.truncate(depth);
        Ok(())
    }
}
pub fn visit_with_apps(
    root: &Path,
    f: &mut impl FnMut(&Path) -> Result<()>,
    apps: &mut std::collections::BTreeSet<PathBuf>,
) -> Result<()> {
    walk_configured(root, f, apps, true)
}
pub(crate) fn walk_configured(
    root: &Path,
    f: &mut impl FnMut(&Path) -> Result<()>,
    apps: &mut std::collections::BTreeSet<PathBuf>,
    configured: bool,
) -> Result<()> {
    let path = root.join(".codegraph/index.toml");
    let opt: Options = if configured && path.is_file() {
        toml::from_str(&source::read(root, &path)?).context("invalid index.toml")?
    } else {
        Options::default()
    };
    let defaults = ["/build/", "/dist/", "/vendor/"];
    let mut rules = Rules {
        include: patterns(root, opt.include.iter().map(String::as_str))?,
        exclude: patterns(
            root,
            defaults
                .into_iter()
                .chain(opt.exclude.iter().map(String::as_str)),
        )?,
        git: Vec::new(),
        respect: opt.respect_gitignore.unwrap_or(true),
    };
    rules.walk(root, f, apps)
}
