use super::*;
use std::hash::{DefaultHasher, Hash, Hasher};

pub type Workspace = (PathBuf, String);
fn marker(root: &Path, lang: &str) -> bool {
    let names: &[&str] = match lang {
        "rust" => &["Cargo.toml"],
        "python" => &["pyproject.toml", "setup.py"],
        "typescript" => &["tsconfig.json", "package.json"],
        "swift" => &["Package.swift", "project.yml"],
        _ => &[],
    };
    names.iter().any(|m| root.join(m).is_file())
}
fn nearest(start: &Path, base: &Path, lang: &str, explicit: bool) -> Workspace {
    for root in start.ancestors() {
        if marker(root, lang) {
            return (root.to_owned(), lang.into());
        }
        if explicit && root == base {
            break;
        }
    }
    (base.to_owned(), lang.into())
}
pub fn skip(name: &str) -> bool {
    name.starts_with('.')
        || matches!(
            name,
            "node_modules" | "target" | "build" | "dist" | "vendor" | "__pycache__"
        )
}
fn visit(dir: &Path, f: &mut impl FnMut(&Path) -> Result<()>) -> Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        if skip(&entry.file_name().to_string_lossy()) {
            continue;
        }
        let kind = entry.file_type()?;
        if kind.is_dir() {
            visit(&entry.path(), f)?
        } else if kind.is_file() {
            f(&entry.path())?
        }
    }
    Ok(())
}
// Use metadata only to invalidate a warm session, never to infer code relationships.
pub fn stamp(root: &Path) -> Result<u64> {
    let mut files = Vec::new();
    visit(root, &mut |p| {
        if language(p).is_some()
            || p.extension()
                .is_some_and(|x| matches!(x.to_str(), Some("toml" | "lock" | "json" | "yml")))
        {
            let meta = p.metadata()?;
            files.push((p.to_owned(), meta.len(), meta.modified()?));
        }
        Ok(())
    })?;
    files.sort_unstable();
    let mut hash = DefaultHasher::new();
    files.hash(&mut hash);
    Ok(hash.finish())
}
pub fn choose(base: &Path, target: &str, args: &Args) -> Result<Workspace> {
    if let Some((file, _, _)) = position(target) {
        let file = base.join(file).canonicalize()?;
        let lang = language(&file).context("unsupported file")?;
        ensure!(
            args.lang.as_deref().is_none_or(|l| l == lang),
            "wrong language"
        );
        return Ok(nearest(
            file.parent().context("missing parent")?,
            base,
            lang,
            args.root.is_some(),
        ));
    }
    let name = target.rsplit('.').next().unwrap_or(target);
    let mut roots = HashSet::new();
    let mut declarations = HashSet::new();
    visit(base, &mut |p| {
        let Some(lang) = language(p) else {
            return Ok(());
        };
        if args.lang.as_deref().is_some_and(|l| l != lang) {
            return Ok(());
        }
        let text = fs::read_to_string(p)?;
        if !text.contains(name) {
            return Ok(());
        }
        let ws = nearest(p.parent().unwrap_or(base), base, lang, args.root.is_some());
        roots.insert(ws.clone());
        if text.lines().any(|line| {
            line.match_indices(name).any(|(at, _)| {
                let prev = line[..at].split_whitespace().next_back();
                matches!(
                    prev,
                    Some(
                        "def"
                            | "fn"
                            | "func"
                            | "function"
                            | "const"
                            | "let"
                            | "class"
                            | "struct"
                            | "enum"
                            | "type"
                            | "interface"
                    )
                ) && !line[at + name.len()..].starts_with(|c: char| c.is_alphanumeric() || c == '_')
            })
        }) {
            declarations.insert(ws);
        }
        Ok(())
    })?;
    let options = if declarations.is_empty() {
        roots
    } else {
        declarations
    };
    ensure!(
        options.len() <= 1,
        "multiple candidate workspaces: use --lang, --root or FILE:LINE:COLUMN"
    );
    if let Some(ws) = options.into_iter().next() {
        return Ok(ws);
    }
    let lang = args
        .lang
        .as_deref()
        .context("no matching source; specify --lang or FILE:LINE:COLUMN")?;
    Ok(nearest(base, base, lang, args.root.is_some()))
}
