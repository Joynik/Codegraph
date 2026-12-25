//! Evaluate project rules and nested gitignore files without running Git.
use super::*;
use ignore::gitignore::{Gitignore, GitignoreBuilder};
use std::{collections::BTreeSet, sync::Arc};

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
pub fn global_settings() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .filter(|h| !h.is_empty())
        .map(|h| PathBuf::from(h).join(".config/codegraph/config.toml"))
}

fn global_paths() -> Result<Vec<String>> {
    use std::{io::Read, os::unix::fs::OpenOptionsExt};
    let Some(path) = global_settings() else {
        return Ok(vec![]);
    };
    let file = match fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(&path)
    {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(vec![]),
        other => other?,
    };
    ensure!(file.metadata()?.is_file(), "invalid global settings file");
    let mut text = String::new();
    file.take(1048577).read_to_string(&mut text)?;
    ensure!(text.len() <= 1048576, "settings too large");
    #[derive(serde::Deserialize)]
    struct Global {
        #[serde(default)]
        exclude: Exclude,
    }
    Ok(toml::from_str::<Global>(&text)
        .map_err(|_| anyhow::anyhow!("invalid settings in {}", path.display()))?
        .exclude
        .paths)
}

impl Local {
    fn read(root: &Path) -> Result<Self> {
        let file = root.join(".codegraph/config.toml");
        let mut rules: Self = if file.try_exists()? {
            toml::from_str(&source::read(root, &file)?)
                .context("invalid index or exclude settings in config.toml")?
        } else {
            Self::default()
        };
        rules.exclude.paths.extend(global_paths()?);
        rules.exclude.paths.sort_unstable();
        rules.exclude.paths.dedup();
        Ok(rules)
    }
}

// Match known generated directories at any depth. A plain env/ can contain source.
pub fn generated(name: &str) -> bool {
    matches!(
        name,
        "graphify-out"
            | "node_modules"
            | "target"
            | "__pycache__"
            | "venv"
            | ".venv"
            | ".env"
            | ".tox"
            | ".nox"
    ) || (name.starts_with('.') && name.ends_with("_cache"))
}
fn virtualenv(dir: &Path) -> bool {
    dir.join("pyvenv.cfg")
        .symlink_metadata()
        .is_ok_and(|m| m.is_file())
}

#[derive(Default, Clone)]
pub struct Exclusions(Option<(PathBuf, Gitignore)>);
impl Exclusions {
    pub fn load(root: &Path) -> Result<Self> {
        Self::from_paths(root, Local::read(root)?.exclude.paths)
    }
    pub fn from_paths(root: &Path, paths: Vec<String>) -> Result<Self> {
        if paths.is_empty() {
            return Ok(Self(Some((root.to_owned(), Gitignore::empty()))));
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
        let Some((root, _)) = &self.0 else {
            return false;
        };
        if !path.starts_with(root) || path == root {
            return false;
        }
        self.configured(path, is_dir)
            || path
                .ancestors()
                .skip(usize::from(!is_dir))
                .take_while(|p| *p != root)
                .any(|dir| {
                    dir.file_name()
                        .and_then(|s| s.to_str())
                        .is_some_and(generated)
                        || virtualenv(dir)
                })
    }
    fn configured(&self, path: &Path, is_dir: bool) -> bool {
        self.0.as_ref().is_some_and(|(root, m)| {
            path.starts_with(root)
                && path != root
                && !m.is_empty()
                && m.matched_path_or_any_parents(path, is_dir).is_ignore()
        })
    }
    pub fn active(&self) -> bool {
        self.0.is_some()
    }
}
type Branch = (PathBuf, Vec<Arc<Gitignore>>);

#[derive(Clone)]
struct Rules {
    project: Exclusions,
    include: Gitignore,
    exclude: Gitignore,
    git: Vec<Arc<Gitignore>>,
    respect: bool,
}
impl Rules {
    fn walk(
        &mut self,
        dir: &Path,
        f: &mut impl FnMut(&Path) -> Result<()>,
        apps: &mut BTreeSet<PathBuf>,
        mut split: Option<(&Path, &mut Vec<Branch>)>,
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
            self.git.push(Arc::new(m))
        }
        let Some(entries) = source::optional(fs::read_dir(dir)) else {
            self.git.truncate(depth);
            return Ok(());
        };
        // When no rule can re-include a child, this walk already pruned
        // every ignored parent. Avoid matching each ancestor for every file.
        let prune = self.include.is_empty();
        let direct_git = prune && self.git.iter().all(|g| g.num_whitelists() == 0);
        let direct_exclude = prune && self.exclude.num_whitelists() == 0;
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
            if kind.is_symlink()
                || self.project.configured(&p, kind.is_dir())
                || (kind.is_dir() && virtualenv(&p))
            {
                continue;
            }
            let git = self
                .git
                .iter()
                .rev()
                .map(|g| {
                    if direct_git {
                        g.matched(&p, kind.is_dir())
                    } else {
                        g.matched_path_or_any_parents(&p, kind.is_dir())
                    }
                })
                .find(|m| !m.is_none())
                .is_some_and(|m| m.is_ignore());
            let excluded = git
                || if direct_exclude {
                    self.exclude.matched(&p, kind.is_dir())
                } else {
                    self.exclude.matched_path_or_any_parents(&p, kind.is_dir())
                }
                .is_ignore();
            if kind.is_dir() {
                if excluded && self.include.is_empty() {
                    continue;
                }
                if codegraph_languages::app_dir(&e.file_name()) {
                    apps.insert(dir.to_owned());
                }
                // Partition at the second level so projects with one large
                // package can share the scan. Bound the queue on wide trees.
                if let Some((root, branches)) = &mut split {
                    if dir == *root {
                        self.walk(&p, f, apps, Some((root, branches)))?;
                        continue;
                    }
                    if branches.len() < 1024 {
                        branches.push((p, self.git.clone()));
                        continue;
                    }
                }
                self.walk(&p, f, apps, None)?;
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
pub fn walk_configured(
    root: &Path,
    f: &mut impl FnMut(&Path) -> Result<()>,
    apps: &mut std::collections::BTreeSet<PathBuf>,
    configured: bool,
) -> Result<Exclusions> {
    let mut rules = rules(root, configured)?;
    rules.walk(root, f, apps, None)?;
    Ok(rules.project)
}

/// Snapshot order is determined by path. Other visitors keep their serial
/// traversal order. Each worker inherits exactly the enclosing ignore files.
pub fn walk_snapshot<T: Default + Send>(
    root: &Path,
    configured: bool,
    apps: &mut BTreeSet<PathBuf>,
    collect: impl Fn(&mut T, &Path) -> Result<()> + Sync,
) -> Result<(Exclusions, Vec<T>)> {
    let mut rules = rules(root, configured)?;
    let mut branches = Vec::new();
    let mut top = T::default();
    rules.walk(
        root,
        &mut |p| collect(&mut top, p),
        apps,
        Some((root, &mut branches)),
    )?;
    if branches.len() < 8 {
        for (dir, inherited) in branches {
            rules.git = inherited;
            rules.walk(&dir, &mut |p| collect(&mut top, p), apps, None)?;
        }
        return Ok((rules.project, vec![top]));
    }
    let mut parts = vec![top];
    let workers = std::thread::available_parallelism()
        .map_or(1, usize::from)
        .min(4);
    let next = std::sync::Mutex::new(branches.into_iter());
    let scan = |mut rules: Rules| -> Result<_> {
        let mut local = T::default();
        let mut dirs = BTreeSet::new();
        loop {
            let branch = next.lock().unwrap_or_else(|e| e.into_inner()).next();
            let Some((dir, inherited)) = branch else {
                break;
            };
            rules.git = inherited;
            rules.walk(&dir, &mut |p| collect(&mut local, p), &mut dirs, None)?;
        }
        Ok((local, dirs))
    };
    std::thread::scope(|scope| -> Result<()> {
        let mut jobs = Vec::new();
        for _ in 1..workers {
            let copy = rules.clone();
            jobs.push(std::thread::Builder::new().spawn_scoped(scope, move || scan(copy))?);
        }
        let (local, dirs) = scan(rules.clone())?;
        parts.push(local);
        apps.extend(dirs);
        for job in jobs {
            let (local, dirs) = job
                .join()
                .map_err(|_| anyhow::anyhow!("snapshot scan failed"))??;
            parts.push(local);
            apps.extend(dirs);
        }
        Ok(())
    })?;
    Ok((rules.project, parts))
}

fn rules(root: &Path, configured: bool) -> Result<Rules> {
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
    Ok(Rules {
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
    })
}
