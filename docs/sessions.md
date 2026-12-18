# Reusable sessions

Run the following in a trusted workspace to pay server startup time before the first query. An
optional agent session-start hook can run `codegraph start --detach` in the project directory.
Codegraph does not detect an editor opening or install hooks.

```sh
codegraph start
codegraph impact ExampleClass.exampleMethod exampleFunction
```

`codegraph start` scans source files and warms detected servers in parallel. JavaScript and
TypeScript share one server. Rust and Python each use their own. Swift is excluded from warmup.
Select `--lang python`, `--lang typescript` or `--lang rust` to start only one language. Narrow
`--root` if the same language has several workspaces. Start runs server initialization and watcher
setup concurrently and waits for both. Use `start --no-index` for servers alone.

During foreground startup the idle timeout begins when all languages finish starting. With `--json`,
one server returns an object. Multiple servers return an array ordered by language. If a server
fails in a mixed project, successful servers remain available. Check the error in the corresponding
entry and exit code 2.

In a read-only sandbox, omit `--idle` and batch targets in one query. Each workspace and language
shares one server within the query. Reuse across commands requires a writable temporary directory
for the session queue. A prepared index can still serve read-only queries.

Current Rust, Python and JS/TS semantic layers answer local function queries without contacting the
session. The watcher refreshes syntax. Started language workers check new publications and refresh
their own semantic layer. Terminal `start` keeps watching even when idle. The worker normally
releases the server after 15 seconds or a shorter `--idle` interval. A later edit or live query can
start it again. For continuous editor output, see [editor events](commands.md#editor-events).

Live queries without `--idle` join an active default 30-second session when available. With indexing
enabled, a cold live query in a Rust or JS/TS project with a recognized manifest starts a reusable
30-second session automatically. This path skips watcher startup. Other live queries run once when
no session exists. Use `--idle 0` to disable reuse. Use the same custom `--idle N` on start and
subsequent queries. An ordinary query with positive `--idle` also creates a reusable session. The
workers share one watcher per project cache. On macOS it uses FSEvents and groups bursts of writes.
It exits after the last worker releases its lease. Queries still validate file metadata in case
events arrive late. Open documents can synchronize on the next query.

A private temporary directory carries requests and responses using atomic file renames. No socket or
network permission is required. Only the initiating command supplies the server executable. Sessions
are isolated by workspace, tool environment and Codex thread when available. Detached sessions,
sessions without a controlling terminal and query-only workers expire after 1–300 idle seconds.
Indexed terminal starts retain their watcher until the terminal closes. If the session is
unavailable, Codegraph warns and runs once. The worker sends full text via didChange for edited open
files when supported, using a UTF-16 replacement range for incremental servers. New, removed or
unopened inputs, manifest changes and unsupported synchronization restart the server. External
dependencies and environment changes may escape detection. Use `--idle 0 --no-index` after such
changes. No project files are required.

In a terminal the session belongs to that terminal. Closing it ends the worker and language server
and releases the watcher lease. Without a controlling terminal, the idle timeout bounds the session.
A detached agent hook must share the same workspace, environment, temporary directory and thread or
session key as subsequent queries to reuse it.

Saved trees use language-specific input sets. Python changes leave Rust and JS/TS trees intact and
vice versa. Rust and JS/TS share invalidation because of IPC. Each set includes all files in those
languages, including new caller sites, plus tracked configuration, explicit positions, server
binaries and script arguments. Use `--no-index` for custom cross-language servers or changes outside
those sets.

## Optional hook

For a session-start hook in a trusted repository, run `codegraph start --detach`. The command
returns after the worker handshake. The `requested` response does not confirm LSP readiness. The
worker initializes independently of the terminal and stops after idle expiry. Use foreground `start`
to diagnose setup failures. Queries prefer a matching terminal session before looking for a detached
one. Repeated detached starts can join an existing worker without extending its timeout. The host
must permit background processes.

When a sandbox denies native file events, the watcher checks source metadata every two seconds. A
source change schedules a rebuild. Git-only revision changes without source changes do not
invalidate lookups in this mode.

## Sharing and diagnostics

For a trusted hook and agent that have different thread IDs, set the same nonempty
`CODEGRAPH_SESSION` in both environments. Choose a distinct name per project and trust boundary.
This replaces only the thread ID in the worker key. The executable, server command, workspace, idle
timeout, PATH, network isolation flag, toolchain and temporary directory still need to match. A
read-only process cannot submit a file-based request. Keep hooks in the same sandbox as queries.

```sh
export CODEGRAPH_SESSION=review
codegraph start --detach
codegraph impact exampleFunction --timings
```

`--timings` writes milliseconds to stderr. Look for `server=reused` on a live request, or
`cached_trees` when a saved tree avoids the server. A fully static lookup needs neither. The group
time includes discovery and queue overhead. Startup and query times are measured inside the serving
process. Parallel groups overlap. Use `total_ms` for CLI wall time. Detached startup measures the
handshake only.

## Idle enrichment

Use `codegraph start --enrich` for a bounded pass over ambiguous names, indirect calls and
unresolved registrations. Use `codegraph start --enrich Example.method` to prioritize specific
targets instead. It prepares impact trees with the requested depth, limits and tests. Use matching
options in later impact queries. A ready server does not imply a saved tree. The worker checks the
foreground queue between targets. Each LSP query gets at most two seconds. Work stops on workspace
drift, server error or idle expiry. A detached start joining an existing worker cannot replace its
plan. Use foreground start to reschedule.
