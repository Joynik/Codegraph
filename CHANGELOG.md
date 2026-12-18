# Changelog

## Unreleased

### Added

- Record graph depth boundaries separately from answer coverage in the journal.
- Show a retry hint for single agent lookups and recover suggestions on cold misses.
- Suggest compound names across naming styles and tolerate one extra or missing word.
- Exclude files and directory trees from project search, graph building and live results.
- Inspect query coverage and timing with an optional journal with configurable retention and
  separate answer capture.
- Configure agent output in `config.toml` and keep opt-in error logs under `.codegraph/logs/`.
- Share repeated edges and excerpts across targets in agent output.
- Find Rust free functions with file-based names such as `example.save`.
- Show Rust match fields in agent excerpts and reduce repeated paths, locations and indentation.
- Resolve ambiguous method names in compact batches using a unique direct call to or from a named
  method.
- Use `cg` for compact impact, caller, callee and reference queries with a 2,000-token estimate.
- Persist Rust and JS/TS function references and call targets for offline queries.
- Inspect index coverage with `index --status` and skip language servers with `index --syntax-only`.
- Separate Rust trait implementations, qualified callbacks and calls inside expression macros.
- Reuse unchanged sources in partial indexes and keep local aliases when a parent config is missing.
- Preserve valid ignore patterns when a neighboring pattern is invalid.
- Release idle language servers during longer sessions and refresh semantic data on edits.
- Correct unknown method owners when a unique match exists and suggest locations on lookup errors.
- Trace qualified Rust enum variants through match arms and inspect their branch calls.
- Keep resolved graph evidence on server failures and mark partial results as incomplete.
- Include method, language and deadline information in opt-in LSP error logs.
- Bound individual language server requests with `--rpc-timeout` and identify failed methods.
- Enable private rotating JSON error logs through global settings.
- Inspect potential file, network, process, event, state and database operations with
  `impact --effects`.
- Request syntax-selected evidence and compact call trees together with `--agent`.
- Warm impact trees in idle sessions with `start --enrich`.
- Reuse saved call trees across unrelated language edits. Rust and JS/TS stay linked for Tauri.
- Keep compatible language servers running when editing open source documents.
- Analyze named static relationships in memory with `--safe` without launching external tools.

### Changed

- Group equivalent method queries and shorten unambiguous owners in compact trees.
- Align compact LSP and graph layout and share the output budget across batched queries.
- Surface candidate operation stages and related Rust setup and storage declarations.
- Reuse saved semantic data across Codex network modes while keeping live servers separate.
- Show Rust guard calls, early returns, error propagation and explicit `None` positions in
  `impact --effects` source order.
- Stream index publication and reject symlinked, non-regular and oversized snapshots (over 1 GiB).

## 0.1.0 — 2026-12-18

### Added

- Initialize project storage and server settings with `codegraph init`. View a short command menu
  with `codegraph` or full help with `codegraph -h`.
- Inspect project configuration, imports, exports and type relationships with `codegraph relations`.
- Resolve local TypeScript path mappings, Rust parent imports and module aliases.
- Inspect query timings and server reuse with `--timings`. Set `CODEGRAPH_SESSION` to share a worker
  between trusted hooks and agent threads in the same environment.
- Reuse LSP-confirmed call trees across sessions and look up incoming calls by destination.
- Import the bundled Codegraph skill from `skills/codegraph` in Skills Manager.
- Distinguish Rust trait declarations from methods on implementing types. Inspect potential Rust and
  TypeScript implementations with `impact --include-possible` through LSP.
- Group call sites with `--compact`, prioritize IPC links under a response budget and use
  `--focus SYMBOL` to request excerpts for a specific symbol.
- Reuse matched Tauri registrations during impact analysis. Unmatched registrations still require a
  reference check.
- Resolve uncertain Rust and TypeScript calls individually and reuse confirmed locations and call
  hierarchy edges within a session.
- Follow grouped Rust imports, explicit re-exports, TypeScript namespaces, class inheritance and
  React useCallback. Inspect candidate callback sites with `--include-possible`.
- License Codegraph under the Apache License 2.0. See [LICENSE](LICENSE).
- Resolve named Rust, TypeScript/JavaScript and Python calls from a shared graph when possible.
  Follow IPC into frontend callers and JSX components within the requested depth.
- Trace registered Tauri commands across TypeScript and Rust with `codegraph ipc`. Indexed Rust
  impact, callers and definition-site references include matching frontend calls.
- Fall back to background metadata checks when native notifications are unavailable.
- Prewarm a reusable language server with `codegraph start`. Watch saved files during indexed
  sessions or with `codegraph index --watch`. Only the indexer launches Git.
- Close terminal sessions on hangup. Use `start --detach` for nonblocking agent hooks.
- Prewarm source searches with `codegraph index` or let Codegraph refresh the index in the
  background. Use `--no-index` for a direct scan.
- Query JavaScript, JSX, MJS and CJS files through the TypeScript server.
- Query definitions, references, incoming and outgoing calls, and change impact from local language
  servers in compact text or JSON.
- Batch symbols per workspace, configure server commands and limit query output.
- Route mixed-language targets, share output space across symbols and abbreviate repeated paths.
- Request temporary language server reuse with `--idle` and inspect Python callback hints.
- Show merged source excerpts with `--context` and cap text or JSON with `--max-tokens`.

### Changed

- Install one executable. Use `codegraph index` for standalone indexing and `codegraph start` for a
  watched index and warm servers.
- Detect project languages with `codegraph start`. Warm servers and query independent workspaces in
  parallel. Select one language with `--lang`.
- Start the language server while the initial index is being built.
- Separate sibling symbols with `|` in compact results. Commas still group repeated call sites.
- Require Microsoft TypeScript 7+ from the project or PATH for JavaScript and TypeScript. Remove the
  legacy language server fallback.

### Fixed

- Keep nested Tauri apps separate even when no commands are registered.
- Refresh cached results and language servers after edits to explicitly queried hidden or excluded
  files.
- Respect local Python imports and destructured JavaScript bindings when linking calls.
- Avoid blocking parallel language startup when a sibling inherits a setup pipe.
- Keep production Rust callers visible after test modules and under negative test conditions.
- Distribute limited IPC and relation results across targets. Use consistent test file detection in
  indexed and language server queries.
- Share one file watcher across language sessions using the same project cache.
- Reduce memory during index updates, bound retained sources and LSP queues, and answer server
  requests during idle periods.
- Resolve dotted TypeScript modules, Python package imports and Rust receivers more accurately.
- Preserve IPC details across cached output formats. Isolate server sessions by tool environment and
  avoid accumulating signal handlers after edits.
- Resolve additional Rust module, trait and macro calls. Distinguish a local binding from the
  function in its initializer. Keep TypeScript parameter types separate from value bindings.
- Report unique directed pairs and callback candidates separately in the index summary.
- Keep fast language servers alive while foreground startup waits for slower servers.
- Detect system TypeScript 7+ even when the temporary directory is read-only.
- Include JavaScript and TypeScript imports in language server reference results without repeating
  original definitions or duplicate sites.
- Reuse language servers across Codex shell calls without requiring Unix socket access.
