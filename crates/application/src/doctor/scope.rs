use super::*;

// Never recurse into HOME or search unrelated nested repositories for a project.
pub(crate) fn is_global(base: &Path, args: &Args) -> Result<bool> {
    if args.root.is_some() || args.config.is_some() {
        return Ok(false);
    }
    if std::env::var_os("HOME")
        .and_then(|p| fs::canonicalize(p).ok())
        .as_deref()
        == Some(base)
    {
        return Ok(true);
    }
    if base.join(".codegraph").try_exists()?
        || base.join(".git").try_exists()?
        || analysis::LANGUAGES
            .iter()
            .any(|l| workspace::marker(base, l))
    {
        return Ok(false);
    }
    for entry in fs::read_dir(base)? {
        let entry = entry?;
        if entry.file_type()?.is_file() && language(&entry.path()).is_some() {
            return Ok(false);
        }
    }
    Ok(true)
}

pub(super) type Groups = BTreeMap<(String, PathBuf), Vec<PathBuf>>;

pub(super) fn samples(base: &Path, args: &Args) -> Result<Groups> {
    let mut examples: BTreeMap<String, BTreeMap<String, String>> =
        toml::from_str(include_str!("samples.toml"))?;
    let mut groups = Groups::new();
    for p in codegraph_languages::PROVIDERS {
        if args.lang.as_deref().is_some_and(|l| l != p.name) {
            continue;
        }
        let root = base.join(p.name);
        fs::create_dir(&root)?;
        let sample = examples.remove(p.name).unwrap_or_else(|| {
            BTreeMap::from([(format!("probe.{}", p.extensions[0]), "\n".into())])
        });
        let mut files = vec![];
        for (name, text) in sample {
            let file = root.join(&name);
            fs::create_dir_all(file.parent().context("probe directory")?)?;
            fs::write(&file, text)?;
            if language(&file) == Some(p.name) && !p.markers.contains(&name.as_str()) {
                files.push(name.into());
            }
        }
        ensure!(
            !files.is_empty(),
            "missing diagnostic sample for {}",
            p.name
        );
        groups.insert((p.name.to_owned(), root), files);
    }
    Ok(groups)
}
