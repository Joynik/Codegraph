//! Large graphs remain one JSON document. A line break between modules lets
//! independent decoders work in parallel without guessing JSON boundaries.
use super::*;
use codegraph_core::graph::Graph;

const PREFIX: &str = "{\"files\":[\n";
const FOOTER: &str = "],\"configs\":";

pub(super) fn write(mut writer: impl Write, graph: &Graph) -> Result<()> {
    if graph.files.is_empty() || (graph.files.len() < 128 && !native::active("dart")) {
        serde_json::to_writer(writer, graph)?;
        return Ok(());
    }
    writer.write_all(PREFIX.as_bytes())?;
    for (n, module) in graph.files.iter().enumerate() {
        if n != 0 {
            writer.write_all(b",\n")?;
        }
        serde_json::to_writer(&mut writer, module)?;
    }
    writer.write_all(b"\n")?;
    writer.write_all(FOOTER.as_bytes())?;
    serde_json::to_writer(&mut writer, &graph.configs)?;
    writer.write_all(b"}")?;
    Ok(())
}

/// Compare final, resolved modules with the immutable base, not just input
/// stamps. A declaration edit can change file-local IDs in untouched callers.
pub(super) fn resolved_changes(data: &[u8], graph: &Graph) -> Result<Option<BTreeSet<PathBuf>>> {
    let Some(body) = data.strip_prefix(PREFIX.as_bytes()) else {
        return Ok(None);
    };
    let mut lines = body.split(|b| *b == b'\n');
    let mut changed = BTreeSet::new();
    let mut encoded = Vec::new();
    for module in &graph.files {
        let Some(line) = lines.next() else {
            return Ok(None);
        };
        encoded.clear();
        serde_json::to_writer(&mut encoded, module)?;
        if line.strip_suffix(b",").unwrap_or(line) != encoded {
            changed.insert(module.path.clone());
            if changed.len() > 64 {
                return Ok(None);
            }
        }
    }
    // Config data lives in the base, outside the replaceable records.
    encoded.clear();
    encoded.extend_from_slice(FOOTER.as_bytes());
    serde_json::to_writer(&mut encoded, &graph.configs)?;
    encoded.push(b'}');
    Ok((lines.next() == Some(encoded.as_slice()) && lines.next().is_none()).then_some(changed))
}

pub(super) fn read<
    G: Default + std::ops::DerefMut<Target = Graph> + serde::de::DeserializeOwned,
>(
    data: &[u8],
) -> Result<G> {
    if data.len() < 2 << 20 || !data.starts_with(PREFIX.as_bytes()) {
        return Ok(serde_json::from_slice(data)?);
    }
    let graph = parallel(std::str::from_utf8(&data[PREFIX.len()..])?)?;
    let mut result = G::default();
    *result = graph;
    Ok(result)
}

fn parallel(body: &str) -> Result<Graph> {
    let (lines, tail) = body.rsplit_once('\n').context("missing graph footer")?;
    let configs = tail
        .strip_prefix(FOOTER)
        .and_then(|s| s.strip_suffix('}'))
        .context("invalid graph footer")?;
    let mut graph = Graph::default();
    let workers = std::thread::available_parallelism()
        .map_or(1, usize::from)
        .min(4);
    // Split by bytes, since source files differ greatly in size.
    let mut rest = lines;
    let chunk = lines.len().div_ceil(workers);
    std::thread::scope(|scope| -> Result<()> {
        let mut tasks = Vec::new();
        while !rest.is_empty() {
            let split = rest
                .get(rest.ceil_char_boundary(chunk)..)
                .and_then(|s| s.find('\n').map(|i| rest.len() - s.len() + i));
            let (batch, last) = match split {
                Some(n) => {
                    let part = &rest[..n];
                    rest = &rest[n + 1..];
                    ensure!(!rest.is_empty(), "trailing module separator");
                    (part, false)
                }
                None => (std::mem::take(&mut rest), true),
            };
            tasks.push(std::thread::Builder::new().spawn_scoped(
                scope,
                move || -> Result<Vec<graph::Module>> {
                    let mut lines = batch.split('\n').peekable();
                    let mut files = Vec::new();
                    while let Some(line) = lines.next() {
                        let item = if last && lines.peek().is_none() {
                            line
                        } else {
                            line.strip_suffix(',').context("missing module separator")?
                        };
                        files.push(serde_json::from_str(item)?);
                    }
                    Ok(files)
                },
            )?);
        }
        graph.configs = serde_json::from_str(configs)?;
        for task in tasks {
            let mut files = task
                .join()
                .map_err(|_| anyhow::anyhow!("graph decoder failed"))??;
            graph.files.append(&mut files);
        }
        Ok(())
    })?;
    Ok(graph)
}

#[test]
fn parallel_layout_preserves_file_order_and_json_compatibility() {
    let mut graph = Graph::default();
    graph.files = (0..300)
        .map(|i| graph::Module {
            path: format!("d/{i:03}-λ\n.rs").into(),
            ..Default::default()
        })
        .collect();
    let mut data = Vec::new();
    write(&mut data, &graph).unwrap();
    let original = serde_json::to_vec(&graph).unwrap();
    let legacy: Graph = serde_json::from_slice(&data).unwrap();
    assert_eq!(serde_json::to_vec(&legacy).unwrap(), original);
    let text = std::str::from_utf8(&data)
        .unwrap()
        .strip_prefix(PREFIX)
        .unwrap();
    assert_eq!(
        serde_json::to_vec(&parallel(text).unwrap()).unwrap(),
        original
    );
    assert!(parallel(&text.replacen(",\n", "\n", 1)).is_err());
}
