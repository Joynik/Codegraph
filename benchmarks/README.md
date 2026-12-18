# Comparison protocol

Freeze Codegraph 0.1.0 (035a5852e4c9659333d393d84eb2409e8f027443) as baseline. Use separate release
builds and pristine archives of Patchbay 5d59fb134092b9d8c0622f146ddc183a19713932. Never share HOME,
TMPDIR, sessions or indexes between builds. Keep toolchain versions, hardware, repository content
and prompts fixed. The historical [review data](../docs/review-benchmarks.md) is not a timing
baseline for 0.1.0.

## CLI

Run measure.py with absolute binary and Patchbay checkout paths and an explicit output filename.
Alternate build order across at least five paired trials. Compare sorted output with multiplicity,
timing diagnostics, median and p95. Verify cold starts, actual reuse and saved hits from stderr.
Report setup separately. A static answer is a separate route. Reject a faster incomplete answer.

## Agents

After authorization, record model and effort. Use fresh identical sessions and the original P0 and
P1 prompts. Compare ordinary search, Graphify, 0.1.0 and candidate in rotated order, at least three
repetitions. Keep the same source tools available. Blind-score anonymized answers. Record total
input, cached input, output, noncached input plus output, tool calls, wall time and first correct
evidence. Keep tool output bytes separate. Report incorrect claims alongside coverage.

## P2 prompt (send only this section)

Review a proposed change to Patchbay. A developer wants to remove a discovered server from multiple
agents by key alone, drop revision checks and write each agent's file immediately. Trace the actual
UI action through the IPC boundary to persistent storage and back to the UI. What happens if two
agents share a file, an editor modifies it after discovery, another entry would change, or the
second write fails? Explain what a retry can safely assume. Distinguish local mutations from durable
changes. Identify relevant tests and one missing failure case. Cite file and line for each
conclusion. Do not edit files. Limit the answer to 650 words.

## Private P2 grading guide

One point for each evidenced item, 30 total. Check against the pinned source before scoring.

1. UI and boundary (6). Selection, confirmation, payload key, per-agent revision, actual invoke
   command and Rust action dispatch. Translation strings alone earn no credit.
2. Discovery (6). Empty list, agent lookup, adapter resolution, folder, configuration path and
   protection of managed entries.
3. Validation (6). Parse source, missing entry, in-memory removal, path and fingerprint revision,
   adapter update with None and round-trip equality for neighbors.
4. Persistence (6). Group by path, conflicting edits, preflight of all sources, second source check,
   atomicity per file and partial-success count. A global rollback claim loses the last two.
5. Recovery (6). Error propagation, UI refresh behavior, retry after partial progress, distinction
   from adoption, named regression test with assertion and concrete additional failure injection.

Primary anchors are DiscoveredServers.tsx, app/api.ts, mcp/sync.rs (795, 960–1017), storage.rs and
mcp/sync/tests.rs (1369 onward). Validate the UI return path independently. Record false positives
and unsupported claims separately. Do not award points for tool choice.

## Resource checks

Run soak.py only on request with a release binary and system ty available. Record CSV for 14,400
seconds with 1, 2, 4 and 8 clients separately. Each ten queries incorporate an edit. Check for
10,000 successful queries and 1,000 edits, retained processes after idle and steady-state RSS by
PID. Repeat with 100,000 and 1,000,000 functions. Sampling between batches misses transient CLI and
index peaks. Use Instruments or time -l separately for those. RSS alone cannot prove a leak.

The static safe route skips disk indexes, Git, LSP, explicit positions and server settings. It skips
symlink entries, checks canonical paths and limits source and configuration input to 8 MiB per file,
128 MiB total and 50,000 files. It assumes a stable directory during inspection. Use OS isolation
for hostile concurrent writers. These input limits do not cap parser heap usage.
