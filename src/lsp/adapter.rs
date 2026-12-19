use super::*;
#[derive(Clone, Copy, Debug, serde::Deserialize, serde::Serialize, PartialEq, Eq)]
pub(crate) enum Adapter {
    #[serde(rename = "rust-analyzer")]
    RustAnalyzer,
    #[serde(skip)]
    Generic,
}
impl Adapter {
    pub fn waits_for_status(self) -> bool {
        self == Self::RustAnalyzer
    }
    pub fn options(self) -> Value {
        if self == Self::RustAnalyzer {
            json!({"checkOnSave":false,"cargo":{"buildScripts":{"enable":false}},"procMacro":{"enable":false}})
        } else {
            Value::Null
        }
    }
}

// A successful empty response is final. Only unavailability or a missing
// operation permits advancing to another candidate.
pub(crate) fn select<T, U>(ordered: &[T], mut connect: impl FnMut(&T) -> Result<U>) -> Result<U> {
    let mut last = anyhow::anyhow!("no compatible server");
    for id in ordered {
        match connect(id) {
            Ok(server) => return Ok(server),
            Err(error) => last = error,
        }
    }
    Err(last)
}
// Coalesce repeated startup failures across short-lived CLI clients. The key
// changes immediately when the binary, arguments or wrapper script changes.
pub(crate) fn connect<T>(
    args: &crate::Args,
    root: &Path,
    identity: Option<u64>,
    attempt: impl FnOnce() -> Result<T>,
) -> Result<T> {
    use std::{
        fs,
        hash::{Hash, Hasher},
        io::{Read, Write},
        os::unix::fs::OpenOptionsExt,
    };
    if args.policy("rust") == crate::analysis::Policy::Legacy || args.no_index || identity.is_none()
    {
        return attempt();
    }
    let base = args.root.as_deref().unwrap_or(root);
    let dir = codegraph::Index::cache_dir(base)?;
    let path = dir.join("rust-start-failure");
    let mut hash = xxhash_rust::xxh3::Xxh3::new();
    (
        root,
        identity,
        args.timeout,
        crate::workspace::dependency_stamp(root, "rust"),
    )
        .hash(&mut hash);
    let key = hash.finish().to_le_bytes();
    let mut previous = [0; 8];
    if path.symlink_metadata().is_ok_and(|m| {
        m.is_file()
            && m.len() == 8
            && m.modified()
                .is_ok_and(|t| t.elapsed().is_ok_and(|age| age < Duration::from_secs(3)))
    }) && fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(&path)
        .and_then(|mut f| f.read_exact(&mut previous))
        .is_ok()
        && previous == key
    {
        bail!("recent Rust server startup failure, retry shortly");
    }
    attempt().inspect_err(|_| {
        let record = || -> std::io::Result<()> {
            let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
            tmp.write_all(&key)?;
            tmp.persist(path)?;
            Ok(())
        };
        if let Err(e) = record() {
            crate::logging::error("semantic_index", &e.into());
        }
    })
}

#[test]
fn selection_stops_at_first_capable_server_even_for_empty_results() {
    let mut tried = Vec::new();
    let answer = select(&["absent", "unsupported", "second", "unused"], |id| {
        tried.push(*id);
        match *id {
            "absent" => bail!("not found"),
            "unsupported" => bail!("no definition provider"),
            _ => Ok(Vec::<String>::new()),
        }
    });
    assert_eq!(tried, ["absent", "unsupported", "second"]);
    assert!(answer.unwrap().is_empty());
}
