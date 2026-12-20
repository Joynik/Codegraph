use codegraph_model::config::ConfigFile;
pub fn read(path: &std::path::Path) -> Option<ConfigFile> {
    let text = codegraph_project::source::read(path.parent()?, path).ok()?;
    let name = text
        .lines()
        .find_map(|l| l.strip_prefix("name:"))?
        .split('#')
        .next()?
        .trim()
        .trim_matches(['\'', '"']);
    (!name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')).then(|| {
        ConfigFile {
            dart_package: Some(name.into()),
            ..ConfigFile::default()
        }
    })
}
