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
#[derive(Default, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Exclude {
    paths: Vec<String>,
}

#[derive(Default, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
struct IndexSettings {
    include: Option<Vec<String>>,
    respect_gitignore: Option<bool>,
}
#[derive(Default, serde::Deserialize)]
#[serde(default)]
struct Local {
    exclude: Exclude,
    index: IndexSettings,
}
impl Local {
    fn read(root: &Path) -> Result<Self> {
        let file = root.join(".codegraph/config.toml");
        if !file.try_exists()? {
            return Ok(Self::default());
        }
        toml::from_str(&source::read(root, &file)?)
            .context("invalid index or exclude settings in config.toml")
    }
}

#[derive(Default)]
pub struct Exclusions(Option<(PathBuf, Gitignore)>);
impl Exclusions {
    pub fn load(root: &Path) -> Result<Self> {
        Self::from_paths(root, Local::read(root)?.exclude.paths)
    }
    fn from_paths(root: &Path, paths: Vec<String>) -> Result<Self> {
        if paths.is_empty() {
            return Ok(Self::default());
        }
        for pattern in &paths {
            ensure!(
                !pattern.trim().is_empty()
                    && !pattern.starts_with(['!', '#'])
                    && !pattern.contains(['\n', '\r'])
                    && !pattern.split('/').any(|part| part == ".."),
                "invalid exclude path: {pattern}"
            );
        }
        let matcher =
            patterns(root, paths.iter().map(String::as_str)).context("invalid exclude pattern")?;
        Ok(Self(Some((root.to_owned(), matcher))))
    }
    pub fn matches(&self, path: &Path, is_dir: bool) -> bool {
        self.0.as_ref().is_some_and(|(root, m)| {
            path.starts_with(root)
                && path != root
                && m.matched_path_or_any_parents(path, is_dir).is_ignore()
        })
    }
    pub fn active(&self) -> bool {
        self.0.is_some()
    }
}
struct Rules {
    project: Exclusions,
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
            if kind.is_symlink() || self.project.matches(&p, kind.is_dir()) {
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
    walk_configured(root, f, apps, true).map(|_| ())
}
pub(crate) fn walk_configured(
    root: &Path,
    f: &mut impl FnMut(&Path) -> Result<()>,
    apps: &mut std::collections::BTreeSet<PathBuf>,
    configured: bool,
) -> Result<Exclusions> {
    let path = root.join(".codegraph/index.toml");
    let mut opt: Options = if configured && path.is_file() {
        toml::from_str(&source::read(root, &path)?).context("invalid index.toml")?
    } else {
        Options::default()
    };
    let local = if configured {
        Local::read(root)?
    } else {
        Local::default()
    };
    if let Some(include) = local.index.include {
        opt.include = include;
    }
    opt.respect_gitignore = local.index.respect_gitignore.or(opt.respect_gitignore);
    let defaults = ["/build/", "/dist/", "/vendor/"];
    let mut rules = Rules {
        project: Exclusions::from_paths(root, local.exclude.paths)?,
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
    rules.walk(root, f, apps)?;
    Ok(rules.project)
}
