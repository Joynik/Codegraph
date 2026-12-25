//! Compare two syntax graphs. Read raw Git objects, never check out the revision,
//! follow repository symlinks, or run analyzers on historical code.
use super::*;
use codegraph::graph::{Graph, Id};
use std::{
    collections::BTreeMap,
    io::{BufRead, BufReader, Read, Write},
    process::{Command, Stdio},
};

fn git(base: &Path) -> Command {
    let mut git = Command::new("git");
    git.current_dir(base)
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null())
        .stderr(Stdio::null());
    git
}

fn history(base: &Path, rev: &str, root: &Path) -> Result<String> {
    let resolved = git(base)
        .args([
            "rev-parse",
            "--verify",
            "--end-of-options",
            &format!("{rev}^{{commit}}"),
        ])
        .output()?;
    ensure!(
        resolved.status.success(),
        "cannot resolve local Git revision"
    );
    let oid = String::from_utf8(resolved.stdout)?.trim().to_owned();
    ensure!(
        oid.len() >= 40 && oid.bytes().all(|b| b.is_ascii_hexdigit()),
        "invalid Git object ID"
    );
    let exclusions = codegraph::Exclusions::load(base)?;
    let mut tree = git(base)
        .args(["ls-tree", "-rz", &oid, "--", "."])
        .stdout(Stdio::piped())
        .spawn()?;
    let mut reader = BufReader::new(tree.stdout.take().context("missing Git tree")?);
    let mut batch = match git(base)
        .args(["cat-file", "--batch"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
    {
        Ok(batch) => batch,
        Err(e) => {
            let _ = tree.kill();
            let _ = tree.wait();
            return Err(e.into());
        }
    };
    let result = (|| -> Result<()> {
        let mut input = batch.stdin.take().context("missing Git input")?;
        let mut blobs = BufReader::new(batch.stdout.take().context("missing Git output")?);
        let mut remaining = codegraph::source::budget();
        let mut record = Vec::new();
        let mut header = String::new();
        let mut count = 0;
        loop {
            record.clear();
            if reader.by_ref().take(65537).read_until(0, &mut record)? == 0 {
                break;
            }
            ensure!(record.pop() == Some(0), "invalid or oversized Git path");
            let (meta, name) = std::str::from_utf8(&record)?
                .split_once('\t')
                .context("invalid Git tree entry")?;
            let mut fields = meta.split_whitespace();
            if !matches!(fields.next(), Some("100644" | "100755")) || fields.next() != Some("blob")
            {
                continue;
            }
            let hash = fields.next().context("missing blob ID")?;
            let path = Path::new(name);
            ensure!(
                path.components()
                    .all(|p| matches!(p, std::path::Component::Normal(_))),
                "invalid repository path"
            );
            if path.file_name().is_none_or(|n| n != ".gitignore")
                && language(path).is_none()
                && !codegraph::graph::is_configuration(path)
            {
                continue;
            }
            if path
                .iter()
                .any(|c| c != ".gitignore" && codegraph::skip(&c.to_string_lossy()))
                || exclusions.matches(&base.join(path), false)
            {
                continue;
            }
            count += 1;
            ensure!(count <= 50000, "history exceeds 50000 inputs");
            writeln!(input, "{hash}")?;
            header.clear();
            blobs.read_line(&mut header)?;
            let size = header
                .trim_end()
                .strip_prefix(hash)
                .and_then(|s| s.strip_prefix(" blob "))
                .context("missing local Git blob")?
                .parse::<u64>()?;
            ensure!(
                size <= codegraph::source::limit(),
                "historical file exceeds CODEGRAPH_MAX_FILE_MIB: {name}"
            );
            remaining = remaining
                .checked_sub(size)
                .context("history exceeds CODEGRAPH_INDEX_INPUT_MIB")?;
            let dest = root.join(path);
            fs::create_dir_all(dest.parent().context("missing parent")?)?;
            let mut file = fs::File::create_new(dest)?;
            let mut end = [0u8; 1];
            ensure!(
                std::io::copy(&mut blobs.by_ref().take(size), &mut file)? == size,
                "short Git blob"
            );
            blobs.read_exact(&mut end)?;
            ensure!(end[0] == b'\n', "invalid Git framing");
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = tree.kill();
        let _ = batch.kill();
    }
    let tree_status = tree.wait();
    let batch_status = batch.wait();
    result?;
    ensure!(
        tree_status?.success() && batch_status?.success(),
        "cannot read local Git tree"
    );
    // Apply the user's current discovery policy on both sides. Never restore
    // historical .codegraph settings or copy server commands into the temporary tree.
    for name in ["config.toml", "index.toml"] {
        let path = base.join(".codegraph").join(name);
        if path.try_exists()? {
            let text = codegraph::source::read(base, &path)?;
            let mut doc = toml::from_str::<toml::Table>(&text)?;
            if name == "config.toml" {
                doc.retain(|k, _| matches!(k, "index" | "exclude"));
            }
            let dir = root.join(".codegraph");
            fs::create_dir_all(&dir)?;
            fs::write(dir.join(name), toml::to_string(&doc)?)?;
        }
    }
    Ok(oid)
}

type Key = (PathBuf, String, usize);
fn functions(root: &Path, g: &Graph, args: &Args) -> Result<BTreeMap<Key, (Id, u128)>> {
    let mut result = BTreeMap::new();
    for (i, m) in g.files.iter().enumerate() {
        if m.functions.is_empty()
            || args
                .lang
                .as_deref()
                .is_some_and(|l| language(&m.path) != Some(l))
        {
            continue;
        }
        let source = codegraph::source::read(root, &root.join(&m.path))?;
        let mut lines = vec![0];
        lines.extend(source.match_indices('\n').map(|(n, _)| n + 1));
        lines.push(source.len());
        let mut occurrences = HashMap::new();
        for (j, f) in m.functions.iter().enumerate() {
            let label = f.label();
            let number = occurrences.entry(label.clone()).or_insert(0);
            let start = lines
                .get(f.line.saturating_sub(1))
                .context("invalid definition line")?;
            let end = lines.get(f.end).copied().unwrap_or(source.len());
            let body = source
                .get(*start..end)
                .context("invalid definition range")?
                .trim_end_matches(['\n', '\r']);
            result.insert(
                (m.path.clone(), label, *number),
                ((i, j), xxhash_rust::xxh3::xxh3_128(body.as_bytes())),
            );
            *number += 1;
        }
    }
    Ok(result)
}

pub fn since(base: &Path, rev: &str, args: &Args) -> Result<Report> {
    let tmp = tempfile::tempdir()?;
    let old = tmp.path().canonicalize()?;
    let oid = history(base, rev, &old)?;
    let baseline = Index::configured(&old)?;
    let current = Index::configured(base)?;
    let before = functions(&old, baseline.graph()?, args)?;
    let after = functions(base, current.graph()?, args)?;
    let mut out = Report::default();
    for (side, index) in [("base", &baseline), ("worktree", &current)] {
        if !index.skipped().is_empty()
            || index
                .graph()?
                .files
                .iter()
                .any(|m| m.incomplete || m.links_incomplete)
        {
            out.errors
                .push(format!("{side}: incomplete syntax coverage"));
        }
    }
    let mut options = args.clone();
    options.tests = true;
    options
        .policies
        .values_mut()
        .for_each(|p| *p = analysis::Policy::Syntax);
    let limit = args.max_results as usize;
    let mut changes = Vec::new();
    for (key, (id, stamp)) in &before {
        match after.get(key) {
            Some((new, value)) if value != stamp => {
                changes.push((key, "modified", &current, *new, "worktree"))
            }
            None => changes.push((key, "deleted", &baseline, *id, "base")),
            _ => {}
        }
    }
    for (key, (id, _)) in &after {
        if !before.contains_key(key) {
            changes.push((key, "added", &current, *id, "worktree"));
        }
    }
    out.omitted = changes.len().saturating_sub(limit);
    changes.truncate(limit);
    let count = changes.len();
    for (n, (key, kind, index, id, side)) in changes.into_iter().enumerate() {
        // Reserve space for every remaining change before expanding its callers.
        options.max_results = (limit - out.rows.len()).div_ceil(count - n) as u64;
        let g = index.graph()?;
        let f = g.function(id);
        let (file, label, _) = key;
        let site = format!("{}:{}:{}", file.display(), f.line, f.col);
        let target = format!("{label} ({side} {site})");
        let mut local = Report::default();
        local.add(
            &options,
            &target,
            kind,
            label,
            site,
            format!("{side} syntax vs {}", &oid[..12]),
        );
        let mut local = graph::trace(index, id, &options, &target, local, false, None)
            .context("unable to trace changed definition")?;
        let mut has_test = f.test;
        for row in &mut local.rows {
            if row.site.starts_with("[test] ") {
                row.kind = "test".into();
                has_test = true;
            }
        }
        if !has_test
            && local.omitted == 0
            && local.errors.is_empty()
            && let Some(first) = local.rows.first_mut()
        {
            first.detail.push_str(" (no test reached within depth)");
        }
        local.limit(options.max_results as usize);
        out.merge(local, Path::new(""));
    }
    Ok(out)
}
