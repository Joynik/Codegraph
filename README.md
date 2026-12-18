# Codegraph

Local Rust CLI for agents on Apple Silicon macOS. Build with `mise run build-release`. Use the
resulting `codegraph` and `codegraph-index` binaries together from the Cargo release directory.

## Queries

See the [agent guide](AGENT-GUIDE.md). Run inside a trusted project or pass the subproject
directory.

```sh
codegraph impact Workspace.save_projects pi_hooks_installed --context 1 --max-tokens 2000
codegraph callers ApplicationProfile._copy_file --depth 2
codegraph refs src/pages/Hooks.tsx:109:14 --json
codegraph def readHooks
codegraph callees ApplicationProfile._copy_file --depth 1
```

Batch across languages from the repository root. Codegraph groups targets by the nearest project
marker and language. Name routing uses declaration hints before asking the server for document
symbols. Use `--lang`, `--root` or a file position to disambiguate. File arguments are relative to
`--root` or the current directory. Reported paths are relative to the search root or the detected
parent workspace. Repeated paths have aliases such as `@1`. Lines and Unicode scalar columns start
at one. The wire format uses zero-based UTF-16. A compact suffix such as `a.rs:10:4,14:8` records
two sites. JSON preserves individual rows.

Use `refs` for all references except declarations. Use `callers` for incoming calls and `callees`
for outgoing calls when supported. The number before an arrow is the distance from the target. A
shared node is expanded only once per target. `impact` adds a definition line and checks references
at the root and at nodes with no incoming calls. A reference can be a callback registration. Verify
its execution in source. For simple positional Python arguments, `callback?` flags possible
invocation lines using the receiver definition and parameter references. Complex argument binding
and indirect calls can be missed. Check IPC, dynamic dispatch and other languages separately.

- `--depth 4` limits call traversal to four edges by default.
- `--max-results 60` limits rows across all targets before text grouping. Omitted counts cover
  discovered rows only. Deeper branches can remain unexplored.
- `--tests` expands test sites in incoming trees. Otherwise heuristic test paths and Rust test
  modules contribute counts and traversal stops at those tests.
- `--timeout 45` bounds server waits in seconds per workspace.
- Exit 0 indicates a completed query within requested depth. Exit 1 indicates startup failure. Exit
  2 covers invalid arguments, query errors and partial output.

## Source context and output budget

Use `--context N` to show each site and up to N surrounding lines on both sides (1–20). By default,
0 disables snippets. Overlapping ranges share one numbered excerpt per file. Text headers such as
`[@1]` refer to the path aliases above the results. JSON adds a `context` object keyed by path and
one-based line number.

`--max-tokens N` limits the whole standard output to 3 × N UTF-8 bytes (32–1,000,000). This
approximation includes formatting and the final newline. Model token counts vary. The default is
unlimited. The cap does not cover diagnostics on stderr, other tools or agent context.

Rows take priority over snippets. Matching lines take priority over their neighbors. When rows must
be dropped, targets share the budget in rounds. Text and JSON keep complete rows and lines. Exit 2
indicates a partial result. Check `omitted` for missing rows and `omitted_context_lines` for omitted
lines around retained sites. If even metadata exceeds the budget, JSON returns a minimal truncated
result with an error count.

## Local source index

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
writer lock. The private `codegraph-index-v3-*` directory under the system temporary directory holds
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

The static graph covers direct functions, simple methods, named relative imports and simple Rust
crate paths. Dynamic dispatch, callbacks, macros, re-exports, complex imports and conditional builds
may be incomplete. An index cannot prove runtime execution. Use a larger depth to follow callers
beyond a bridge. Frontend continuation uses known static edges only and skips unparsed modules.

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

## Optional reuse

Run the following in a trusted workspace to pay server startup time before the first query. An
optional agent session-start hook can invoke the first command in the project directory. Codegraph
does not detect an editor opening or install hooks.

```sh
codegraph start --lang rust
codegraph impact Workspace.save_projects pi_hooks_installed
```

With one workspace, `codegraph start` detects the language. Select `--lang python`,
`--lang typescript` (also JavaScript) or `--lang rust` for mixed projects. Narrow the root with
`--root` for multiple workspaces in one language. Start waits for server initialization and watcher
setup. Use `start --no-index` for the server alone.

Queries without `--idle` join an active default 30-second session if available, otherwise they run
once. Use `--idle 0` to force a fresh server. Use the same custom `--idle N` on start and subsequent
queries. An ordinary query with positive `--idle` also creates a reusable session. The session
starts a companion watcher for indexed queries. On macOS it uses FSEvents and groups bursts of
writes. It exits with the session. Queries still validate file metadata in case events arrive late.
The next query restarts the LSP if workspace inputs changed.

A private temporary directory carries requests and responses using atomic file renames. No socket or
network permission is required. Only the initiating command supplies the server executable. Sessions
are isolated by workspace, tool environment and Codex thread when available. The worker stops after
1–300 idle seconds, a failed query or a client disconnect during a request. If the session is
unavailable, Codegraph warns and runs once. A source or manifest metadata change triggers a fresh
server on the next request. External dependencies and environment changes may escape detection. Use
one-shot mode after such changes. No project files are required.

In a terminal the session belongs to that terminal. Closing it ends the worker, language server and
companion watcher. Without a controlling terminal, the idle timeout bounds the session. A detached
agent hook must share the same workspace, environment, temporary directory and Codex thread as
subsequent queries to reuse it.

### Optional hook

For a session-start hook in a trusted repository, run `codegraph start --detach --lang rust`. The
command returns after the worker handshake. The `requested` response does not confirm LSP readiness.
The worker initializes independently of the terminal and stops after idle expiry. Use foreground
`start` to diagnose setup failures. Queries prefer a matching terminal session before looking for a
detached one. Repeated detached starts can join an existing worker without extending its timeout.
The host must permit background processes.

When a sandbox denies native file events, the watcher checks source metadata every two seconds. A
source change schedules a rebuild. Git-only revision changes without source changes do not
invalidate lookups in this mode.

## Servers

Defaults are embedded from [servers.toml](servers.toml). Override individual keys in
`~/.config/codegraph/servers.toml` or use `--config PATH`. Commands are argument arrays. Set
`prefer_project_tsc = false` to force the configured TypeScript command. Use only trusted
configurations and repositories. The CLI runs installed tools and can execute the local TypeScript
binary. Servers can write caches or run build tools. Rust build scripts and procedural macros are
disabled in initialization options, which can reduce coverage.

Rust uses rust-analyzer, Python uses ty, TypeScript 7 uses the local native tsc when present. The
fallback typescript-language-server needs compatible tsserver files. Swift is experimental.
SourceKit-LSP definitions worked outside the sandbox, but references missed a call without an index.

Name lookup scans matching source files and requests document symbols. It skips hidden paths,
symlinks and common dependency or build directories. For ambiguous names, unsupported document
symbols or large projects, use a file position. No persistent Codegraph index, background service or
project setup is required.

Run `mise run verify` with Python 3 for the test-only LSP peer.
