//! Apply complete file replacements to the last worker reply, never to an
//! unrelated on-disk publication. Storage still validates all coordinates.
use anyhow::{Result, ensure};
use codegraph_api::{GRAPH_PROTOCOL, NativeGraph, NativeWorkspace};
use serde::Deserialize;
use std::{collections::BTreeSet, path::Path};

#[derive(Deserialize)]
struct Reply {
    language: String,
    version: u32,
    revision: Option<u64>,
    base: Option<u64>,
    replace: Option<Vec<usize>>,
    workspaces: [NativeWorkspace; 1],
}

#[derive(Default)]
pub(super) struct Revisions {
    current: u64,
    workspace: NativeWorkspace,
    // Wire bytes conservatively bound retained records between full replies.
    bytes: u64,
}

impl Revisions {
    pub fn reusable(&self, files: &[&Path]) -> bool {
        self.current != 0 && self.workspace.files == files
    }

    pub fn apply(&mut self, files: &[&Path], frame: &[u8], limit: u64) -> Result<NativeGraph> {
        let Reply {
            language,
            version,
            revision,
            base,
            replace,
            workspaces: [ws],
        } = serde_json::from_slice(frame)?;
        ensure!(
            language == "dart" && version == GRAPH_PROTOCOL,
            "invalid Dart protocol"
        );
        let full = match (revision, base, replace) {
            (None, None, None) if self.current == 0 => ws, // Legacy worker.
            (Some(next), base, replace) => {
                ensure!(
                    self.current.checked_add(1) == Some(next),
                    "invalid Dart revision"
                );
                ensure!(
                    !ws.partial && ws.external.is_empty() && ws.conditional.is_empty(),
                    "unsupported Dart evidence"
                );
                match (base, replace) {
                    (None, None) => {
                        ensure!(ws.files == files, "unexpected Dart selection");
                        self.workspace = ws;
                        self.bytes = frame.len() as u64;
                    }
                    (Some(prev), Some(ids)) => {
                        ensure!(
                            self.reusable(files) && prev == self.current,
                            "stale Dart patch"
                        );
                        self.replace(ids, ws)?;
                        self.bytes = self.bytes.saturating_add(frame.len() as u64);
                        // Discard a session that has grown beyond the reply budget.
                        if self.bytes > limit {
                            self.bytes = serde_json::to_vec(&self.workspace)?.len() as u64;
                            ensure!(self.bytes <= limit, "Dart graph exceeds budget");
                        }
                    }
                    _ => anyhow::bail!("incomplete Dart patch"),
                }
                self.current = next;
                self.workspace.clone()
            }
            _ => anyhow::bail!("invalid Dart frame"),
        };
        Ok(NativeGraph {
            version,
            language,
            workspaces: vec![full],
        })
    }

    fn replace(&mut self, ids: Vec<usize>, patch: NativeWorkspace) -> Result<()> {
        let count = ids.len();
        let changed: BTreeSet<_> = ids.into_iter().collect();
        let ws = &mut self.workspace;
        ensure!(
            patch.files.is_empty()
                && changed.len() == count
                && changed.last().is_none_or(|&i| i < ws.files.len()),
            "invalid Dart replacement set"
        );
        let owns = |id: usize| changed.contains(&id);
        ensure!(
            patch.definitions.iter().all(|d| owns(d.at.0))
                && patch
                    .sites
                    .iter()
                    .all(|(from, at, _)| owns(from.0) && from.0 == at.0)
                && patch
                    .callbacks
                    .iter()
                    .chain(&patch.deferred)
                    .all(|p| owns(p.0))
                && patch.partial_files.iter().all(|&i| owns(i)),
            "Dart patch crosses replacement set"
        );
        ws.definitions.retain(|d| !owns(d.at.0));
        ws.sites.retain(|(_, at, _)| !owns(at.0));
        ws.callbacks.retain(|p| !owns(p.0));
        ws.deferred.retain(|p| !owns(p.0));
        ws.partial_files.retain(|&i| !owns(i));
        ws.definitions.extend(patch.definitions);
        ws.sites.extend(patch.sites);
        ws.callbacks.extend(patch.callbacks);
        ws.deferred.extend(patch.deferred);
        ws.partial_files.extend(patch.partial_files);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn reject_stale_or_unowned_replacements_and_remove_deleted_records() {
        let mut state = Revisions::default();
        let files = [Path::new("a.dart"), Path::new("b.dart")];
        let original = json!({"language":"dart","version":3,"revision":1,"workspaces":[{
            "files":files,"definitions":[],"sites":[],"partial":false,"partial_files":[0,1]
        }]})
        .to_string();
        state.apply(&files, original.as_bytes(), 4096).unwrap();
        let mut patch = json!({"language":"dart","version":3,"revision":2,"base":0,"replace":[0],"workspaces":[{
            "files":[],"definitions":[],"sites":[],"partial":false
        }]});
        let mut apply =
            |frame: &serde_json::Value| state.apply(&files, frame.to_string().as_bytes(), 4096);
        assert!(apply(&patch).is_err());
        patch["base"] = json!(1);
        patch["workspaces"][0]["partial_files"] = json!([1]);
        assert!(apply(&patch).is_err());
        patch["workspaces"][0]["partial_files"] = json!([]);
        assert_eq!(apply(&patch).unwrap().workspaces[0].partial_files, [1]);
        assert!(apply(&patch).is_err());
    }
}
