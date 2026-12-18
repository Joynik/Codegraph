# Reusable sessions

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

In a read-only sandbox, omit `--idle` and batch targets in one query. Each workspace and language
shares one server within the query. Reuse across commands requires a writable temporary directory
for the session queue. A prepared index can still serve read-only queries.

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

## Optional hook

For a session-start hook in a trusted repository, run `codegraph start --detach --lang rust`. The
command returns after the worker handshake. The `requested` response does not confirm LSP readiness.
The worker initializes independently of the terminal and stops after idle expiry. Use foreground
`start` to diagnose setup failures. Queries prefer a matching terminal session before looking for a
detached one. Repeated detached starts can join an existing worker without extending its timeout.
The host must permit background processes.

When a sandbox denies native file events, the watcher checks source metadata every two seconds. A
source change schedules a rebuild. Git-only revision changes without source changes do not
invalidate lookups in this mode.
