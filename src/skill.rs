//! Project-only skill installation. Never follow or replace externally managed paths.
use super::*;
use std::io::Write;
const FILES: [(&str, &str); 2] = [
    ("SKILL.md", include_str!("../skills/codegraph/SKILL.md")),
    (
        "agents/openai.yaml",
        include_str!("../skills/codegraph/agents/openai.yaml"),
    ),
];
const OWNER: &str = ".codegraph-managed";

fn dir(path: &Path) -> Result<bool> {
    match path.symlink_metadata() {
        Ok(m) => Ok(m.is_dir()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            fs::create_dir(path)?;
            Ok(true)
        }
        Err(e) => Err(e.into()),
    }
}
fn fingerprint(path: &Path) -> Result<Option<String>> {
    use std::os::unix::fs::MetadataExt;
    let mut hashes = Vec::new();
    for name in FILES.map(|(name, _)| name) {
        let file = path.join(name);
        let Ok(meta) = file.symlink_metadata() else {
            return Ok(None);
        };
        if !meta.is_file() || meta.nlink() != 1 || meta.len() > 1024 * 1024 {
            return Ok(None);
        }
        hashes.push(format!(
            "{:016x}",
            xxhash_rust::xxh3::xxh3_64(&fs::read(file)?)
        ));
    }
    Ok(Some(hashes.join("-")))
}
fn write(path: &Path, content: &str) -> Result<()> {
    let mut tmp = tempfile::NamedTempFile::new_in(path.parent().context("missing parent")?)?;
    tmp.write_all(content.as_bytes())?;
    tmp.persist(path)?;
    Ok(())
}
pub fn install(root: &Path, update: bool) -> Result<&'static str> {
    let agents = root.join(".agents");
    let parent = agents.join("skills");
    let dest = parent.join("codegraph");
    if !dir(&agents)? || !dir(&parent)? {
        return Ok("external");
    }
    let lock = fs::File::open(&parent)?;
    lock.try_lock()?;
    if let Ok(meta) = dest.symlink_metadata() {
        let marker = dest.join(OWNER);
        if !meta.is_dir()
            || !marker
                .symlink_metadata()
                .is_ok_and(|m| m.is_file() && m.len() == 33)
            || !dest
                .join("agents")
                .symlink_metadata()
                .is_ok_and(|m| m.is_dir())
        {
            return Ok("external");
        }
        let previous = fs::read_to_string(&marker)?;
        if fingerprint(&dest)?.as_deref() != Some(&previous) {
            return Ok("modified");
        }
        if !update {
            return Ok("installed");
        }
        for (name, body) in FILES {
            write(&dest.join(name), body)?;
        }
        write(
            &marker,
            &fingerprint(&dest)?.context("skill update incomplete")?,
        )?;
        return Ok("updated");
    }
    ensure!(!update, "Skill not installed. Run codegraph skill install.");
    let temp = tempfile::tempdir_in(&parent)?;
    let path = temp.path();
    fs::create_dir(path.join("agents"))?;
    for (name, body) in FILES {
        fs::write(path.join(name), body)?;
    }
    fs::write(
        path.join(OWNER),
        fingerprint(path)?.context("skill installation incomplete")?,
    )?;
    fs::rename(path, dest)?;
    Ok("installed")
}
pub fn run(root: &Path, args: &Args) -> Result<bool> {
    let update = match args.targets.as_slice() {
        [s] if s == "install" => false,
        [s] if s == "update" => true,
        _ => bail!("Usage: codegraph skill install|update"),
    };
    let status = install(root, update)?;
    if args.json {
        println!("{}", json!({"skill":status}));
    } else {
        println!(
            "skill {status}{}",
            if matches!(status, "external" | "modified") {
                " (left unchanged)"
            } else {
                ""
            }
        );
    }
    Ok(true)
}
