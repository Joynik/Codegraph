//! Project-only skill installation. Never follow or replace externally managed paths.
use super::*;
use std::{io::Write, os::unix::fs::MetadataExt};
const FILES: [(&str, &str); 2] = [
    (
        "SKILL.md",
        include_str!("../../../skills/codegraph/SKILL.md"),
    ),
    (
        "agents/openai.yaml",
        include_str!("../../../skills/codegraph/agents/openai.yaml"),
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
                .is_ok_and(|m| m.is_file() && m.nlink() == 1 && matches!(m.len(), 33 | 67))
            || !dest
                .join("agents")
                .symlink_metadata()
                .is_ok_and(|m| m.is_dir())
        {
            return Ok("external");
        }
        let previous = fs::read_to_string(&marker)?;
        let Some(current) = fingerprint(&dest)? else {
            return Ok("modified");
        };
        // A pending marker permits each file to be either its old or staged version.
        let pending = previous.split_once('\n');
        let resumable = pending.is_some_and(|(old, new)| {
            let (Some((a, b)), Some((x, y)), Some((u, v))) = (
                old.split_once('-'),
                new.split_once('-'),
                current.split_once('-'),
            ) else {
                return false;
            };
            (u == a || u == x) && (v == b || v == y)
        });
        if current != previous && !resumable {
            return Ok("modified");
        }
        if !update && !resumable {
            return Ok("installed");
        }
        let mut staged = Vec::new();
        for (name, body) in FILES {
            let file = dest.join(name);
            let mut temp =
                tempfile::NamedTempFile::new_in(file.parent().context("missing parent")?)?;
            temp.write_all(body.as_bytes())?;
            staged.push((file, temp));
        }
        let next = FILES
            .map(|(_, body)| format!("{:016x}", xxhash_rust::xxh3::xxh3_64(body.as_bytes())))
            .join("-");
        ensure!(
            fingerprint(&dest)?.as_ref() == Some(&current),
            "skill changed during update"
        );
        write(&marker, &format!("{current}\n{next}"))?;
        for (file, temp) in staged {
            temp.persist(file)?;
        }
        write(&marker, &next)?;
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

#[test]
fn interrupted_update_can_resume_but_preserves_user_changes() {
    let d = tempfile::tempdir().unwrap();
    let root = d.path();
    install(root, false).unwrap();
    let dest = root.join(".agents/skills/codegraph");
    let next = fingerprint(&dest).unwrap().unwrap();
    fs::write(dest.join("SKILL.md"), "old").unwrap();
    fs::write(dest.join("agents/openai.yaml"), "previous").unwrap();
    let old = fingerprint(&dest).unwrap().unwrap();
    fs::write(dest.join(OWNER), format!("{old}\n{next}")).unwrap();
    fs::write(dest.join("SKILL.md"), FILES[0].1).unwrap();
    fs::write(dest.join("agents/openai.yaml"), "user").unwrap();
    assert_ne!(install(root, true).unwrap(), "updated");
    assert_eq!(
        fs::read_to_string(dest.join("agents/openai.yaml")).unwrap(),
        "user"
    );
    fs::write(dest.join("agents/openai.yaml"), "previous").unwrap();
    assert_eq!(install(root, true).unwrap(), "updated");
    assert_eq!(fingerprint(&dest).unwrap().unwrap(), next);
    assert_eq!(fs::read_to_string(dest.join(OWNER)).unwrap(), next);
}
