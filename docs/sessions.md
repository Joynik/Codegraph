# Reusable sessions

Run `codegraph start` or `codegraph watch` in a trusted project. One watcher per project cache
updates the index. Each client can disconnect independently. The last disconnect stops the watcher
and its servers.

| Command | When the connection ends |
| --- | --- |
| `start` in a terminal | The terminal closes or you run `stop` |
| `start` without a terminal | After the longest selected server idle interval |
| `start --foreground` | The parent exits, the editor sends SIGTERM or you press Ctrl+C |
| `start --detach` | After the hook timeout or `stop --detach` |

Use `status` to check the project. Use `stop --all` to end every connection. For editor integration,
see [editor events](commands.md#editor-events).

The default `syntax` mode keeps the local graph current without starting language servers. With
[LSP enabled](servers.md#analysis-modes), the worker warms selected servers in parallel. One project
can contain several workspaces for the same language. Each workspace and language pair has its own
server slot and saved layer. Use `--lang` to select one language or `--root` to narrow discovery.
Inspect `codegraph status --json` for workspace errors.

Each refresh shares one snapshot across workspaces. An unrelated edit can leave an idle server
asleep. Successful refreshes renew matching nonterminal idle clients. Edits do not extend detached
hook deadlines. [Rust Native](modules.md#optional-native-analysis) requires explicit indexing.

Each language has its own idle timeout. Watching continues. An edit or live query can restart a
server. Saved results remain usable. When native notifications fail, Codegraph normally polls every
two seconds. For shorter sessions, it polls at half the shortest active nonterminal idle interval if
that is faster. The worker checks for pending edits before closing an idle connection.

An ordinary live query can reuse a server without starting a watcher. Use `--idle 0` to run once.
`start --no-index` warms private servers only. It requires
[live access](queries.md#choose-the-evidence-source) for all selected languages. Project `status`
and `stop` manage the shared watcher. Use the same trusted environment and configuration across
clients. Restart after changing tools.

Rust clients using the same Codegraph executable, workspace, server command, user, temporary
directory and compatible tool and sandbox settings share a queue across terminals and agent
sessions. Requests run in sequence. A watcher taking over from a regular query waits for pending
work and replaces the server. An explicit `--idle 0` request resets a warm Rust server. Independent
editor extensions and incompatible environments can still start separate processes.

## Graph reuse

With a watcher running, single-position callers, callees and impact queries can reuse one decoded
Syntax or Native snapshot. The CLI validates inputs on every request. A new publication replaces the
cache. The watcher releases it after 60 seconds without eligible queries. Snapshots larger than 96
MiB on disk bypass this cache. This limit does not cap decoded memory.

Use `--timings` to see `graph_cache=loaded` or `graph_cache=reused`. Use `--idle 0` for one-shot
queries. Safe mode, live servers, effect queries and explicit overlays bypass watcher graph reuse.

## Server idle timeouts

Set positive whole seconds in `~/.config/codegraph/config.toml`. Override individual languages in
`.codegraph/config.toml`. These are the defaults.

```toml
[rust-lsp]
idle_timeout = 1800

[swift-lsp]
idle_timeout = 300

[python-lsp]
idle_timeout = 30

[javascript-lsp]
idle_timeout = 300

[dart-lsp]
idle_timeout = 300

[html-lsp]
idle_timeout = 30

[css-lsp]
idle_timeout = 30
```

JavaScript and TypeScript share the same server and timeout. `--idle N` overrides the selected
languages for that invocation. The explicit `--config PATH` option selects one file over built-in
defaults. The hook lifetime remains independent.

A live query in a recognized project can start a reusable server. For loose files or `--no-index`,
set a timeout explicitly to enable reuse without a running server. A watcher uses the longest active
connection timeout for each language. Run `start` again after editing the settings. Check
`status --json` for the per-language `idle_timeout` map and the longest interval in
`server_idle_seconds`.

## Optional hook

Run `codegraph start --detach` from a session-start hook. It returns after the worker handshake.
Check `status --json` for readiness. Each matching query renews the hook, including index hits. File
edits and status checks do not renew it. Repeating the hook replaces its timeout.

Uncomment the setting in `~/.config/codegraph/config.toml` or override it in
`.codegraph/config.toml`. Use a positive whole number of minutes.

```toml
[session]
hook_timeout_minutes = 30
```

## Sharing and diagnostics

For a trusted hook and agent that have different thread IDs, set the same nonempty
`CODEGRAPH_SESSION` in both environments. Choose a distinct name per project and trust boundary.
This key identifies the hook for renewal and disconnection. A read-only process cannot submit a
file-based request. Keep hooks in the same sandbox as queries.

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
drift, server error or idle expiry. A new connection can reuse an existing plan. Restart the project
watcher to replace the plan.
