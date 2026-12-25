# Codegraph command reference

Run `codegraph COMMAND [TARGETS] [OPTIONS]` from the root of a trusted project. One executable
handles queries, indexing and background workers.

The short entry point `cg` uses the same commands and settings. In text mode,
`cg impact exampleFunction` is equivalent to
`codegraph impact exampleFunction --compact --max-tokens 2000`. The same defaults apply to
`callers`, `callees`, `refs` and `explain`. The estimate uses three UTF-8 bytes per token. Explicit
`--max-tokens` values take precedence. For call trees, use `--agent` or set `agent = true` under
`[global]` in [settings](servers.md) to include source evidence. JSON and other commands keep their
usual defaults. Use `codegraph` for full text output.

| Command | Purpose | What stays running |
| --- | --- | --- |
| [init](#init) | Set up the project, build the graph and run start | Watcher and optional servers |
| [doctor](#doctor) | Check settings, server availability and index coverage | Nothing |
| [skill](#skill) | Install or update the bundled project skill | Nothing |
| [index](#index) | Create or refresh the local graph | Nothing |
| [start / watch](#start) | Reuse or refresh the graph and warm enabled servers | Watcher and optional servers |
| [status](#status) | Show project watch, index and server state | No change |
| [stop](#stop) | Disconnect one client or stop the whole project | Other clients keep watching |
| [explain](#explain) | Inspect candidates at a source position | Nothing |
| [def](#def) | Find definitions | Uses the session if available |
| [refs](#refs) | Find references, including uses outside calls | Uses the session if available |
| [callers](#callers) | Find functions that call a target | Uses the session if available |
| [callees](#callees) | Find functions a target calls | Uses the session if available |
| [impact](#impact) | Trace callers, references, tests and supported bridges | Uses the session if available |
| [ipc](#ipc) | Trace registered Tauri commands across languages | Nothing |
| [relations](#relations) | Inspect configuration files, imports, exports and types | Nothing |
| [Options](#all-options) | Check defaults, ranges and output controls | |

```sh
codegraph
codegraph -h
codegraph -V
```

Use the first command for a short menu, the second for detailed help and the third for the version.
`codegraph -v` and `codegraph --version` print the same version.

## Project setup

### init

```sh
codegraph init
codegraph init --index-only
codegraph init --root ./example --lang rust --idle 120
```

Run once to create `.codegraph/cache/`, a local `.codegraph/config.toml` and a private
`.codegraph/.gitignore`. The first initialization also creates `~/.config/codegraph/config.toml`
when HOME is available. Codegraph [updates older settings](servers.md#settings-updates) and
preserves active overrides. Local settings override global keys except for
[exclusion lists](servers.md#project-exclusions), which add up. An explicit `--config FILE` replaces
server settings. Discovery still uses both exclusion lists.

Human-readable progress goes to stderr. Each stage reports storage and settings, the optional skill,
indexing or server startup. Use `--json` for machine-readable output without progress.

The default builds a syntax graph and starts a watcher. If a language server fails, the index
remains available. Use `--index-only` to skip the watcher and servers. Supports `--root`, `--json`,
`--timings` and the server options of `start`. Do not combine `--index-only` with `--detach`.

### doctor

Run `codegraph doctor` for a short summary per language. Add `--full` to see checks, fallback
reasons and fixes. Identical workspace results share one block. Use `--json` for individual rows.

In your home directory or outside a project, doctor checks global settings for all compiled
languages. It never searches nested projects in this mode. With `--check`, doctor uses isolated
temporary samples. This verifies analyzer availability, not the dependencies of a specific project.
Global JSON includes `"scope": "global"` with null index and watcher fields.

A local `.codegraph`, `.git`, language manifest or supported source file in the current directory
selects project checks outside your home directory. An explicit `--root DIR` or `--config FILE` also
selects project checks. Use `--root .` for an unmarked project with only nested sources.

Doctor compares configured and effective modes for each workspace. It checks paths and settings
without starting analyzers. `ready` means the initial checks passed. `unchecked` means a requirement
still needs a live check. Workspace grouping is approximate until the check resolves project
membership.

```bash
codegraph doctor
codegraph doctor --full
codegraph doctor --check --full --lang rust
codegraph doctor --check --all --json
```

Use `--check` only in trusted projects. It parses sample source, runs selected Native workers and
sends a request to selected language servers. Native can analyze the whole workspace. The command
does not refresh the Codegraph index. External programs can create their own caches. Rust checks
include Cargo, rustc, Cargo.toml, rust-src and offline dependency resolution.

Add `--all` to inspect alternative modes. Disabled servers stay disabled. For dynamic mode, check
the backend and watcher state. An indexed workspace can switch to dynamic when its watcher stops.

`verified` means the probe succeeded. `partial` marks incomplete Native coverage. Inspect `coverage`
separately for the saved index. Exit code 2 indicates a failed selected mode or no matching files.
Optional alternatives do not affect the exit code. Invalid settings return 1. If startup falls back
to syntax, follow the warning and run the check for that language.

### skill

`init` installs the bundled skill in `.agents/skills/codegraph/` unless you pass `--no-skill`. Use
`codegraph skill install` to add it later. Use `codegraph skill update` after upgrading Codegraph.
Both commands preserve external links, unmanaged copies and local edits.

### index

```sh
codegraph index
codegraph index --syntax-only
codegraph index --status --json
codegraph index --status --why
codegraph index --root ./example --events
codegraph index --lang rust --index-timeout 3600
```

Build file filters and static relationships, including calls, imports and Tauri links. Reuse
unchanged files. The [index summary](graph.md#reading-the-index-summary) describes syntax. In
[syntax mode](servers.md#analysis-modes), the default, indexing runs without language servers. In
indexed or dynamic mode the indexer also requests semantic data from available servers. Use `--lang`
to limit enrichment. Use `--syntax-only` to avoid launching servers. Use `--status` with optional
`--json` to inspect freshness, skipped files and confirmed counts without a rebuild. Use the same
`--config` as during indexing. The status describes local function coverage. It cannot prove runtime
dispatch. Use `--root` to limit indexing. For queries, a file position can distinguish identical
names.

A current snapshot can still have skipped files. Check `coverage` and each language's `skipped`
count. Queries with missing source coverage return partial evidence or an error. A stale Native
snapshot falls back to current syntax until you run `codegraph index`.

Add `--why` to list affected files, changed inputs, relevant byte limits and recovery steps. JSON
includes `reasons` and `omitted_reasons`. Use `--max-results` to adjust the list length.

In Rust Native mode, dependency checks run offline before analysis. For a trusted project, use
`codegraph index --fetch-deps` to allow a one-time download of missing dependencies and rebuild the
snapshot even if the sources are unchanged. This can contact registries and Git hosts. The option
does not enable downloads for watch, queries or later indexing. Rust uses a temporary copy of
Cargo.lock with Cargo 1.97 or newer. Older versions require an up-to-date lockfile. If the check
fails, inspect the workspace diagnostic and run
`cargo metadata --offline --locked --format-version 1` in that workspace for details.

For Native languages, `index --status --json` reports `complete_files` and `partial_files`
separately from `call_sites`, `resolved_calls` and `unresolved_calls`. These counts exclude
callbacks. A complete workspace may still call libraries outside the indexed project or use dynamic
dispatch.

With Rust semantic analysis enabled, Codegraph groups Cargo members under one server using
`cargo metadata --offline --locked --no-deps`. Independent packages keep separate servers. If
metadata is unavailable, the nearest package marker determines ownership.

For workspaces with at least 256 Rust files, Codegraph asks for definitions at declarations, call
sites and identifiers matching local function names. It inverts unique local answers to collect
references. Non-call aliases and generated uses can be missing. In JSON status, `occurrences`
reports lookup counts and how many declarations received one unambiguous answer.

If analysis stops, rerun `codegraph index` with the same configuration. Codegraph can resume from a
private checkpoint when source and server settings still match. A checkpoint has state `partial` and
never supplies query results. Use `--timings` to separate startup from analysis.

A synchronized server reuses unaffected references after trailing blank lines or an isolated
function addition or removal at the end of a file. Changes to imports, shared names and settings
trigger a full language pass.

For [Python Native](../tools/python-native/README.md), set `mode = "native"` in `[python]` and run
`index` or `watch`. Select `dynamic` with `backend = "native"` in `[python-dynamic]` for on-demand
refresh. Use one Python project root per invocation.

For [Rust Native](modules.md#optional-native-analysis), set `mode = "native"` under `[rust]`. Run
`index` or `watch` to refresh it. Select `dynamic` and `[rust-dynamic]` with `backend = "native"` to
refresh on demand.

For the legacy `--rust-native` overlay, pass the same absolute worker path to `index` and to
`callers`, `callees` or `impact`. This selects indexed Rust analysis for that invocation and
bypasses Rust LSP. Use the worker only with trusted code. It can run Cargo build scripts and
procedural macros. Reindex after edits. The watcher does not refresh the legacy overlay.

### start

`codegraph watch` is an alias for `codegraph start`. Both accept the same options and return the
terminal prompt after startup. Check `codegraph status` for `Watch ON`.

```sh
codegraph start
codegraph start --lang python
codegraph start --detach
codegraph start --foreground --events
```

In an empty project, the watcher reports `watch.started` with `--events`. It indexes the first
supported source file and starts the configured server for its language when enabled. `--no-index`
still requires an existing workspace because it only warms servers.

One process watches the project and warms enabled language servers in parallel. No separate index
step is required. Terminal startup returns when ready. Closing that terminal releases its
connection. Without a terminal, the connection uses the longest selected server idle timeout. Use
`--detach` for a hook that returns immediately and expires after 30 idle **minutes** by default. Use
`--foreground` for an editor that keeps the command running. See [sessions](sessions.md) for
lifecycle and settings.

To warm private servers alone, use `start --no-index` with live access enabled for every selected
language. This bypasses the shared watcher. Other options include `--root`, `--lang`, `--config`,
`--timeout`, `--idle`, `--enrich`, `--json`, `--events` and `--timings`.

A warm server can answer new queries. A saved tree can answer a matching repeat query even after the
server exits. Codegraph saves eligible LSP-confirmed results automatically during queries. Running
`index` or `start` alone does not precompute every possible query.

### status

`codegraph status` prints one line, for example `Running · Watch ON · Index current · LSP idle`. An
idle language server can restart on demand. The index can remain current after watch stops. Use
`status --json` for the process ID, clients, servers, errors and coverage. Supports `--root`.

### stop

`codegraph stop` releases the current terminal or noninteractive connection.
`codegraph stop --detach` releases the matching hook. `codegraph stop --all` disconnects every
client in this project, including editors. The last disconnect stops the watcher and its servers.
The saved index remains available. Supports `--root` and `--json`.

### Editor events

For a trusted project with a `.codegraph` directory, launch one foreground client per project root.
The worker can manage multiple workspaces for the same language.

```sh
codegraph start --foreground --events --root ./example
```

Read stdout as JSON Lines. Keep stderr for diagnostics. Each event has a numeric `version` and a
stable `event` ID. Ignore unknown fields and IDs within version 1. With Rust LSP enabled, a typical
stream looks like this.

```jsonl
{"version":1,"event":"start.started"}
{"version":1,"event":"index.completed"}
{"version":1,"event":"server.ready","language":"rust","idle":1800}
{"version":1,"event":"watch.started","lifetime":"foreground"}
{"version":1,"event":"index.updated","updated":1}
{"version":1,"event":"watch.stopped"}
```

| ID | Meaning |
| --- | --- |
| `index.started`, `start.started` | The command began. Initialization is pending |
| `index.completed` | Initial indexing finished or the index was current |
| `index.partial` | Source or semantic coverage was incomplete. Check stderr and `index --status` |
| `server.ready`, `server.failed` | Foreground start result for `language`. Ready includes `idle` in seconds |
| `watch.started` | Observation is active. Lifetime is `foreground`, `terminal` or `idle` |
| `index.updated` | A new index was published. Optional `updated` counts reparsed sources, excluding deletions |
| `index.failed` | Refresh failed. Observation continues |
| `watch.stopped` | The editor disconnected. Other clients can keep watching |
| `command.failed` | Command execution failed. Read `error` and check the exit code |

On workspace close, send SIGTERM to the child and wait for exit. Handle EOF and process exit even if
a forced termination prevents a final event. Use `start --foreground --events` for continuous
events. `start --events` reports startup only and returns control to the caller. One-shot
`index --events` exits after indexing. Use `--events` separately from `--json`, `--status` and
`--detach`.

## Symbol queries

Replace the examples with a name, an owner and member such as `ExampleClass.exampleMethod`, or a
position such as `src/example.ts:12:5`. Lines and Unicode columns start at one. Supply several
targets to share a session and an output budget.

The five commands `def`, `refs`, `callers`, `callees` and `impact` accept `--root`, `--lang`,
`--config`, `--timeout`, `--idle`, `--no-index`, `--max-results`, `--context`, `--focus`,
`--max-tokens`, `--json`, `--compact` and `--timings`.

### explain

```sh
cg explain src/main.rs:12:5
codegraph explain demo.py:5:5 --json
```

Use a declaration or call position. The answer identifies syntax, Native or saved language server
evidence. Conditional targets appear separately. Rejected rows identify displaced bindings and
same-name definitions without a recorded edge. An unresolved position has no verified target. The
command reads saved server evidence without starting a live server.

### def

```sh
codegraph def exampleFunction
codegraph def src/example.py:12:5 --json
```

Locate the declaration or implementation of a symbol. Use a position when names conflict.

### refs

```sh
codegraph refs ExampleClass.exampleMethod --context 1
```

Find uses outside the definition. Syntax reports resolved calls and IPC sites only. It returns exit
code 2 for incomplete symbol references, even when it finds matches. A server can also identify
imports or values passed as callbacks. See [query coverage](queries.md#partial-results).

### callers

```sh
codegraph callers ExampleClass.exampleMethod --depth 1
```

Trace incoming calls. Use `--depth 1` for direct callers, `--tests` to expand test sites and
`--include-possible` to include candidate callback registrations.

### callees

```sh
codegraph callees exampleFunction --depth 2
```

Choose a function that calls another local function. Follow outgoing calls up to `--depth` levels.
If static analysis cannot answer and live access is disabled, the command can return exit code 2.

### impact

```sh
cg impact ExampleClass.exampleMethod exampleFunction
cg impact exampleFunction --effects
codegraph impact exampleFunction --depth 3 --tests --include-possible
```

Inspect the definition and trace incoming calls. Check references and supported Tauri bridges. Use
`--depth`, `--tests` and `--include-possible` to adjust scope. Possible implementations and
callbacks need source verification. Use [effects](graph.md#potential-effects) to check possible
writes and other operations in outgoing calls.

#### Compare with a Git revision

```sh
cg impact --since HEAD
codegraph impact --since HEAD~1 --depth 3 --json
```

Compare the current project, including eligible untracked sources, with a local Git commit.
Codegraph reads raw blobs into a temporary directory and builds two syntax graphs. It leaves the
checkout and saved index unchanged. Both graphs use current discovery settings.

Added and modified functions use working tree callers. Deleted functions use base callers and base
coordinates. Test callers expand automatically. A missing test path within the selected depth does
not prove that no tests exist.

Matching uses relative path, qualified name and occurrence order. The comparison uses source lines
within each function. A rename or move can appear as a deletion and an addition. Changes outside
function ranges can be absent. Use a revision without explicit targets, `--effects`, `--safe`,
`--no-index`, `--rust-native`, `--focus` or `--context`.

## Index queries

These queries wait for a current index. They accept `--root`, `--json`, `--compact`,
`--max-results`, `--max-tokens` and `--timings`.

### ipc

```sh
codegraph ipc
codegraph ipc example_command exampleFunction --json
```

List Tauri links or filter by Rust command or frontend function. Standard output includes the
caller, handler and registration locations. Use `--context` or `--focus` for source excerpts.

### relations

```sh
codegraph relations config
codegraph relations paths
codegraph relations compiles embeds launches
codegraph relations interop
codegraph relations process-entry process-arg --json
codegraph relations import export --max-results 20
codegraph relations ExampleType --lang rust --json
```

List structural evidence by kind, exact symbol, file path fragment or detail fragment. Omit the
filter for all kinds. Kind names take priority over text matches. Use `--lang` to restrict source
modules. Configuration records describe the whole project.

| Filter | Evidence |
| --- | --- |
| `interop` | All cross-language evidence listed below, separate from direct calls |
| `wire-schema` | Matching Rust Serialize and Swift Decodable names and key sets |
| `process-entry`, `process-arg` | Resolved child scripts or compiled entry points and argument positions |
| `file-transfer`, `file-candidate` | Matching literal file paths or possible JSON exchange with dynamic paths |
| `ffi-symbol` | An explicit imported ABI name with a unique export |
| `unix-socket`, `stdio` | Matching Unix socket paths or child streams with pipe evidence |
| `compiles` | Literal compiler inputs from Rust command builders, Makefile recipes and build scripts |
| `embeds`, `launches` | Source files traced to a unique embedded or launched build output |
| `config`, `paths` | Recognized files and TypeScript path patterns |
| `decorator`, `await` | Python decorators and awaited functions |
| `import`, `export` | Imported names and exported bindings |
| `struct`, `enum`, `type`, `trait`, `class`, `interface` | Declarations |
| `signature` | Method signatures and function properties without bodies |
| `trait-method`, `implements-method` | Rust trait methods and their implementations |
| `impl`, `implements`, `extends`, `uses-type` | Implementation, inheritance and type-use sites |

Cross-language rows identify source and destination locations. The `process-arg` number counts user
arguments starting at 1 across runtimes. Codegraph inspects literal Rust command builders, Python
subprocess argument lists and Node child process calls. It does not execute them. A shared key set
does not verify field types. A file candidate pairs a JSON writer and decoder by schema and source
context. Check the actual paths before relying on that connection. Native symbol matching does not
check ABI compatibility. Paths used for file and socket matching are fingerprinted. Dynamic shell
expressions and ambiguous producers can leave gaps.

## All options

| Option | Meaning and default |
| --- | --- |
| `-h`, `--help` | Show command and option help |
| `-V`, `-v`, `--version` | Show the installed version |
| `--root DIR` | Search from DIR, default current directory |
| `--lang LANG` | Select a compiled provider. The default build accepts `rust`, `python`, `typescript` (includes JS), `swift` (experimental), `html`, `css` and `dart` |
| `--config FILE` | Select a trusted TOML server configuration |
| `--no-skill` | Skip skill installation during `init` |
| `--index-only` | Initialize without launching servers |
| `--rust-native PATH` | Absolute path to the optional Rust worker. Index builds direct call evidence. Callers, callees and impact reuse it. Use only with trusted projects and binaries because Cargo can execute build scripts and procedural macros. |
| `--syntax-only` | Build syntax and IPC without launching language servers |
| `--fetch-deps` | Allow a one-time Native dependency download for a trusted project and rebuild the index |
| `--why` | Explain missing, stale and partial coverage with `index --status` |
| `--since REV` | Compare changed functions and tests with a Git commit using `impact` |
| `--status` | Inspect index freshness and semantic coverage without refreshing |
| `--foreground` | Keep the editor client attached to the project |
| `--all` | Inspect alternative modes with doctor or stop all clients with stop |
| `--check` | Run live analyzer checks with doctor |
| `--full` | Show grouped checks and fixes with doctor |
| `--events` | Stream [editor events](#editor-events) for `index` or `start`. Add `--foreground` to keep receiving updates |
| `--enrich` | On start, warm up to eight impact trees. Optionally supply named targets or positions |
| `--detach` | Start or stop a hook connection |
| `--safe` | In-memory static impact, callers, callees, ipc or relations. No Git, servers or disk cache |
| `--no-index` | Bypass the index, saved trees and automatic refresh. Queries and startup require [live access](queries.md#choose-the-evidence-source) |
| `--rpc-timeout N` | Per LSP request after initialization, 1–600 seconds, default 5. The overall deadline still applies |
| `--timeout N` | Server startup or live query in seconds, 1–600, default 45 |
| `--index-timeout N` | Semantic analysis per workspace after startup, 1–86400 seconds, default 1800 |
| `--idle N` | Override [server idle timeouts](sessions.md#server-idle-timeouts) in seconds. Use 0 for a one-shot query. Start requires a positive value |
| `--depth N` | Maximum call distance, 1–16, default 4 |
| `--max-results N` | Explicit batch limit, 1–2,000. Default 60, per target for token-limited compact trees (2,000 overall) |
| `--context N` | Surrounding lines per side, 0–20, default 0 |
| `--focus SYMBOL` | Restrict excerpts to one label. Enables one context line by default |
| `--tests` | Expand test callers instead of reporting counts |
| `--include-possible` | Show supported candidate callbacks and implementations |
| `--effects` | Show possible effects and direct calls in source order for named impact targets |
| `--no-agent` | Ignore the agent default from config.toml for this query |
| `--agent` | Compact explain or call trees. Named call trees include selected source evidence. Default budget 2,000 |
| `--compact` | Group repeated paths and calls in text |
| `--json` | Return JSON. Query status is `found`, `none`, `partial` or `error`. Incompatible with `--compact` |
| `--max-tokens N` | Approximate output cap, 32–1,000,000, default unlimited. Allows 3 UTF-8 bytes per token |
| `--timings` | Write elapsed milliseconds and available session diagnostics to stderr |

Exit 0 means success. Exit 1 means startup or execution failed. Exit 2 indicates invalid arguments,
a query error or partial results. See [output conventions](queries.md) and
[session behavior](sessions.md).
