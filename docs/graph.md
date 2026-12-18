# Local source index

Run `codegraph-index --root .` at project startup to prepare the index. It prints a summary and
exits. Use the same root and temporary directory for queries. By default the CLI starts the adjacent
indexer in the background when the index is missing, corrupt or stale. Queries continue with
ordinary scans when necessary. Use `--no-index` to bypass both reading and refreshing the index.
Installing just the query binary also allows ordinary scans.

The index filters candidate files for Rust, Python, JavaScript and TypeScript name lookups.
Codegraph verifies matches in source and routes calls through the graph or language server. Swift
files bypass the filter. JavaScript uses the TypeScript server and `--lang typescript`. Use a
project with a compatible TypeScript installation and JS support enabled.

Each query checks source paths and metadata including size, inode, modification and change times.
Only the indexer checks Git HEAD. Untracked and ignored source files follow the same directory rules
as ordinary scans. Use `codegraph-index --watch` for standalone monitoring until Ctrl+C. Only
changed or new files need fresh filters. The worker replaces the entire snapshot atomically under a
writer lock. The private `codegraph-index-v5-*` directory under the system temporary directory holds
paths, metadata, call graphs, Tauri edges and binary filters. Treat these as sensitive project data.
The OS can evict the cache.

## Hybrid call graph

The indexer parses changed Rust, TypeScript/JavaScript and Python files with Tree-sitter. A shared
graph records functions, methods, named components, calls and JSX renders. It relinks unchanged
callers after a file moves or changes. Languages stay separate unless a bridge supplies explicit
evidence. Swift continues to use its language server.

```sh
codegraph-index
codegraph callers Workspace.save_projects --depth 1
codegraph callers readHooks --depth 2
codegraph impact Workspace.save_projects pi_hooks_installed --depth 6 --max-results 100
```

With a current index, named callers, callees and impact requests try local traversal first. Graph
rows carry a `graph` suffix. JSX rendering is labeled separately. Missing or ambiguous definitions,
unresolved candidate calls and potentially indirect impact references can send the entire target to
LSP. Other targets in the same batch can still use the graph. File positions, definitions and
references use LSP. Use `--no-index` for a direct LSP check.

Rust supports grouped crate imports and explicit public renames. TypeScript supports relative named
re-exports, named default functions, namespace calls, class field arrows, same-file inheritance and
arrow functions wrapped in an imported React useCallback. Cyclic re-exports stop resolution. Dynamic
dispatch, macros, wildcard exports and conditional builds may be incomplete.

Use `callers NAME --include-possible` with the `codegraph` command to see possible function
arguments and JSX handlers in local graph results. A `callback?graph` row records a passed function.
Traversal stops there. A bare arrow represents a language server result. The `graph` label
identifies static analysis. The `lspgraph` label marks a call site resolved by the language server.
An index cannot prove runtime execution. Use a larger depth to follow callers beyond a bridge.
Frontend continuation uses known static edges only and skips unparsed modules.

For trait or interface methods, try `codegraph impact Store.save --include-possible`. During full
Rust and TypeScript impact queries, servers with implementation support can return method bodies as
`impl?` leaves. These are possible dispatch targets. Codegraph does not count them as calls. Use
`--no-index` to force the server query. Package aliases and cross-crate calls can also require
server resolution.

## Selective server checks

For Rust and TypeScript, Codegraph can ask the server for the definition at up to 12 unresolved call
sites per target. A unique location must match a function in the current graph. If a check fails,
the target falls back to a full language server query. Indirect references can also require a full
impact query. A confirmed definition does not guarantee runtime dispatch.

### Reverse lookups and saved trees

On first incoming traversal, Codegraph builds reverse lookup tables for the loaded graph. Calls
through aliases use the resolved symbol. Unresolved calls still require verification.

With a current index, Codegraph stores successful local call trees containing LSP-confirmed edges
for `impact`, `callers` and `callees`. Each target has its own entry, so a batch can combine saved
and live targets. The mode, depth, result limit, tests setting, server command and workspace must
match. Codegraph applies formatting and the token budget after lookup. Trees can contain definition
text. Requests with snippets, possible implementations, duplicate targets in a group, or
`--no-index` bypass this cache. Errors, truncated trees and empty results are never saved.

The private temporary index directory holds up to 256 tree files of 256 KiB each. Each write uses
atomic replacement. Metadata changes to sources, manifests, tracked settings or server executables
invalidate old entries. The checksum detects incomplete or mismatched records. External
dependencies, ignored directories and changes behind toolchain shims may escape detection. Use
`--idle 0 --no-index` for a fresh LSP check.

The session caches nonempty definition arrays and call hierarchy edges in memory, up to 1,024
entries and 4 MiB of serialized keys and values. A workspace stamp change replaces the session's
server and cache. For changes outside the workspace use `--idle 0 --no-index`.

## Tauri command graph

Run from the application directory that contains both frontend sources and `src-tauri`. The
standalone query waits for a current index, including on first use. It needs the companion indexer
for refreshes and does not start a language server.

```sh
codegraph ipc
codegraph ipc change read_hooks --json
codegraph ipc readHooks --context 1
codegraph impact Workspace.save_projects pi_hooks_installed --depth 4
```

`ipc` lists static links by command or frontend function name. Each link includes the call, Rust
function and registration sites. JSON rows carry the destination in `tauri`. The indexer uses
Tree-sitter to parse literal calls through named Tauri imports, including aliases, and to join them
with registered Rust commands. Ambiguous definitions are skipped. Dynamic names, indirect wrappers,
renamed commands, conditional builds and complex module aliases can escape detection. These are
static candidates, not proof of runtime execution.

Indexed Rust `impact` and `callers` append incoming IPC edges at the next depth when LSP reaches a
command definition. Remaining depth follows frontend callers through the shared graph. Rust `refs`
includes IPC sites when queried at a command definition. Use a file position or `--lang rust` to
disambiguate names. `--no-index` keeps the original language-server-only behavior. Use `ipc` to
check coverage explicitly if the index is unavailable or a workspace is nested.
