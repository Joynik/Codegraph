# Changelog

## Unreleased

## 0.12.1 — 2026-12-30

### Changed

- Reduce Dart Native memory use during consecutive edits after a large initial analysis. The first
  edit can take longer while the analyzer reloads libraries.
- Reuse validated Dart package listings and check large dependency sets in parallel. Dart Native now
  uses analyzer 14.8.0.

## 0.12.0 — 2026-12-30

### Added

- Reuse the Dart Native analyzer during `codegraph watch`. Group Dart saves for 25 ms in Dart-only
  sessions, reuse validated calls and save small graph updates separately. Cache linked summaries on
  disk, prepare shared Flutter libraries with `codegraph-native-dart --prepare-sdk` and reclaim idle
  memory while keeping the last edited library ready.
- Index Dart and Flutter projects with the official Dart analyzer in Native mode. Use
  `[dart-dynamic]` with `backend = "native"` for on-demand refresh without a language server.
- Trace Dart calls from field and top-level initializers, including deferred provider factories.
  Find screens returned by GoRouter builders with `codegraph relations route --lang dart`.
- Resolve explicit super constructors, generic constructors and function arguments in Dart.
- Follow Dart re-exports, cascades, primary and redirecting constructors, and constructor
  references. Trace calls through imported types, mixins, generic results, extensions and callable
  objects.
- Infer Dart callback parameters from local dependency sources. Follow typed collections and resolve
  project extensions on Flutter types in Syntax mode.
- Follow Dart casts, type checks and switch patterns. Infer generic callback types from arguments
  and trace chained Flutter fields and operators to project extensions.
- Distinguish same-named Dart functions in nested blocks. Follow numeric expressions, nested SDK
  fields, generic bounds and type arguments passed to inherited methods.
- Infer Dart callback parameters by argument name. Follow inherited package members and collection
  chains such as `entries.map((e) => e.value).first`.

### Changed

- Reuse Dart dependency signatures when edits preserve the requested names, imports and package
  inputs. Refresh the signatures when those inputs change.
- Skip unrelated Dart dependency declarations during Syntax indexing. Keep export directives so that
  re-exported classes remain visible.

### Fixed

- Refresh Dart Native call targets after edits to imported packages. Reject watcher connections that
  select a different Dart SDK or worker. Report partial analysis accurately and remove abandoned
  temporary cache files.
- Keep Dart type information across comments, class declaration line breaks and static fields named
  like math constants. Recognize prefixed Flutter screens and ignore unrelated GoRoute classes.
- Count immediately invoked Dart closures as direct calls. Keep ordinary Dart values out of possible
  callbacks after live definition and reference queries.
- Renew idle Syntax and Native clients after indexing edits in their selected language.
- Count all omitted static references when a query limits the number of results.

### Security

- Keep Dart analysis in `--safe` mode inside the project input budget by skipping external packages.

## 0.11.0 — 2026-12-25

### Added

- Explain declaration and call targets with `explain FILE:LINE:COLUMN`.
- Inspect changed functions, callers and tests with `impact --since REV`.
- Show skipped files, stale inputs and recovery steps with `index --status --why`.

### Changed

- Scan large directory trees in parallel during index validation. Share Native analysis work across
  threads and store Rust caller positions once per function.
- Decode large saved graphs in parallel and reuse one validated graph in a running watcher for
  repeated position queries. Release closed Python syntax trees and limit Rust worker scratch space.
- Reduce repeated graph loading, bridge scans and report copies. Bound semantic serialization and
  check Native input budgets before sending files to workers.

### Fixed

- Honor project exclusions during cold definition lookups. Keep stale Native positions out of
  current source excerpts and preserve conditional targets in definition and reference queries.
- Validate the same snapshot across parallel language servers. Report skipped inputs in events and
  query results.
- Preserve imported functions across unrelated methods. Apply test path rules by language.
- Respect function-scoped JavaScript bindings in Tauri links and omit Swift outputs from inputs.
- Share effect limits across targets and preserve matching lines ahead of surrounding context.

## 0.10.2 — 2026-12-25

### Fixed

- Keep watching empty projects and index the first supported source file without a restart.

## 0.10.1 — 2026-12-24

### Fixed

- Resolve additional Rust trait calls, including `FromIterator::from_iter`, with rust-analyzer
  libraries 0.0.373 in Rust Native.

## 0.10.0 — 2026-12-22

### Changed

- Summarize doctor checks by language. Use `--full` for grouped details. Running doctor from home or
  outside a project checks global settings without scanning nested projects.

### Fixed

- Find Rust and Python Native workers when launching Codegraph through Homebrew symlinks.

## 0.9.0 — 2026-12-21

### Added

- Show configured and effective analysis modes per workspace in `codegraph doctor`. Use `--check`
  for live probes and `--all` to include alternatives. Report fallback to syntax during
  initialization, indexing and watcher startup.

## 0.8.1 — 2026-12-21

### Changed

- Python Native now uses the official ty 1.5.0 release. Source builds verify its pinned submodule
  and checksums. Call resolution can differ from the previous development snapshot.

### Fixed

- Invalidate Python Native snapshots when the source or patch manifest changes.

## 0.8.0 — 2026-12-21

### Added

- Recover Python Native calls through decorators, inheritance and factories. Track conditional
  targets and callback candidates separately.
- Use the bundled Python Native worker powered by ty. Set `mode = "native"` in `[python]` or choose
  `backend = "native"` in `[python-dynamic]` for on-demand refresh.
- Trace Tauri commands across Cargo packages, custom application layouts, forwarding functions,
  endpoint options and component scripts.
- Rust Native reports conditional calls under alternate features or platforms separately.

### Fixed

- Keep nested class methods out of Python lexical lookup and reject conflicting Indexed targets.
- Preserve distinct conditional Native destinations at a shared call site. Classify Python closure
  changes, overrides and alternative callables in branches and collections.
- Resolve more Rust calls through assertion macros, result chains and incomplete dereference types.
- Preserve source positions when parsing lint attributes on Rust pattern fields.

## 0.7.0 — 2026-12-21

### Added

- Link Native calls across workspaces and report file coverage separately from resolved calls. Use
  `codegraph index --fetch-deps` to download missing dependencies for a trusted project.
- Build a Rust call graph with the bundled Native worker during indexing or watching. Select Native
  for dynamic Rust queries to refresh missing or stale snapshots on demand.
- Resolve qualified Rust trait calls from the type of the first argument.
- Build and verify Linux x86_64 and arm64 release archives alongside macOS arm64.

### Changed

- Process structural data in parallel after Native exits. Reuse local observations from unchanged
  files while rebuilding call targets and cross-language links.

### Fixed

- Preserve Rust installation calls when linking Swift launch targets. Ignore locally shadowed Tauri
  calls in JavaScript loops and named function expressions.
- Report incomplete results when a worker fails or returns partial links. Stop worker processes when
  indexing is interrupted and refresh cached graphs after nested dependency changes.
- Keep project lockfiles unchanged during Native analysis and use locally installed Rust sources.
  Codegraph no longer attempts to install missing Rust components.

## 0.6.1 — 2026-12-20

### Fixed

- Check pending edits before closing an idle watcher or its language server. Short idle sessions now
  poll sooner when filesystem notifications are unavailable.

## 0.6.0 — 2026-12-20

### Added

- Select a trusted Rust Native worker for indexed direct calls with `--rust-native`.
- Retry calls when their dependencies resolve. Infer Rust generic defaults, selected iterator
  extensions and conversion targets from later arguments. Recognize explicit bitflags declarations.
- Track borrowed Rust receivers, nested patterns and iterator adapters. Use visible traits and
  argument types to narrow method choices.
- Infer Rust receivers across generic calls, aliases, associated types and iterator callbacks. Use
  expected types to resolve conversions and distinguish fallible conversions.
- Follow Rust calls through local Cargo dependencies, nested modules, split implementations, trait
  defaults and typed conversions in syntax mode. No Cargo process or server is needed.
- Share a language server across Cargo workspace members and resolve calls across packages.
- Resume interrupted semantic indexing. Use `--index-timeout` to control the analysis budget
  independently of server startup and individual requests.
- Inspect cross-language serialization keys, process arguments, file exchange, native symbols,
  process entry points, Unix sockets and standard streams with `codegraph relations interop`.
  Dynamic file paths remain explicitly marked candidates.
- Follow Rust calls in asynchronous selection and join macros. Keep patterns separate from calls.
- Link Swift files compiled together across folders. Inspect compiler inputs, embedded binaries and
  executable launches with `codegraph relations compiles embeds launches`. Existing indexes rebuild
  on first use.

### Fixed

- Keep active watcher sessions alive during edits. Ignore read-only filesystem events and avoid
  restarting idle language servers for unrelated edits. Share one snapshot across workspaces.
- Rebuild saved language results when previously skipped sources fit the indexing budget.
- Resolve compiler inputs that start with `./` and rebuild older indexes on first use.

## 0.5.0 — 2026-12-20

### Added

- Resolve more Rust calls without a language server. Follow generic aliases, tuple fields, callback
  results, error downcasts, struct updates and imports in shared test modules. Use host OS and
  default Cargo features to distinguish conditional definitions.

### Fixed

- Recover Rust functions and calls after conditional fields in struct patterns. Keep source
  positions intact and report remaining syntax errors. Existing indexes rebuild on first use.

## 0.4.0 — 2026-12-20

### Added

- Run `codegraph watch` as an alias for `codegraph start`. Both commands return the terminal prompt
  while the watcher keeps the graph current.
- Index and watch multiple workspaces of the same language in one project. Each workspace keeps its
  own language server and semantic cache. Use `codegraph status --json` to inspect individual
  workspace errors and coverage.

## 0.3.0 — 2026-12-19

### Added

- Trace markup from textarea values to possible DOM insertions, targets and styles. Recognize
  Tailwind custom variants and distinguish CSS pseudo-classes from class selectors.
- Follow Dart calls through reassignment, method chains, asynchronous returns, generated parts,
  extension methods, typed widget callbacks and Riverpod providers.
- Analyze Dart and Flutter code with Tree-sitter. Enable the Dart SDK language server to verify call
  targets and look up references. Existing settings migrate to template version 9.
- Follow DOM event handlers, resolvable selector expressions, possible generated nodes and style
  changes. Match structural CSS selectors and static JSX, TSX, Vue and Svelte templates. Store index
  relations in compact rows. Rebuild older indexes on first use.
- Trace literal JavaScript and TypeScript DOM queries to page elements and matching CSS rules. Show
  possible class changes separately from static selector matches.
- Index HTML and CSS with Tree-sitter. Follow local stylesheets, scripts and CSS imports. Optionally
  verify document links and custom properties with the servers bundled with VS Code.
- Resolve Swift fields on nested types, enumerated closure parameters and SwiftUI style labels.
- Follow Swift calls across build targets, overloads, extensions, collections and SwiftUI chains.
  Report recovered and incomplete Swift parses.
- Keep Rust legacy filtering separate from inferred Swift, Python and TypeScript calls.
- Trace TypeScript calls through lazy React components, hooks, typed collections and promises. Show
  forwarded JSX callbacks as candidates and name test bodies in Playwright, Vitest and Jest.
- Recognize namespace imports of Tauri invoke and show inline JSX handlers in relations.
- Follow Python calls across imported base classes, constructor fields, annotated returns, loops and
  comprehensions. Resolve inherited methods and zero-argument super calls in the syntax graph.
- Resolve Rust calls across Cargo library, binary and integration test targets. Follow re-exports,
  unambiguous wildcard imports, distributed impl blocks and nested iterator bindings.
- Resolve Rust calls through iterators, closures, enum fields in match arms, block imports and
  nested calls in supported macros without starting a language server.
- Follow Rust method calls through return types, tuples, generic arguments, fields and common
  wrappers in the local graph. Recheck dependent calls when a declaration changes.
- Enable `dynamic_fallback` per language to let indexed queries use live analysis when the project
  watcher cannot maintain that language. Show configured and effective modes in `status`.
- Follow registered Tauri calls from a frontend function into Rust with `callees`.
- Resolve Rust crate-root aliases and simple typed receivers. Show Tauri registration and definition
  sites in compact traversal results. Prefer effect locations over repeated command signatures under
  tight text budgets.
- Choose `syntax`, `indexed` or `dynamic` independently for Rust, Python, JS/TS and Swift. Dynamic
  queries save verified local call edges and references for other queries.
- Group server settings by language and agent mode under `[global]`. JavaScript and TypeScript share
  `[javascript]`. Existing settings migrate automatically.
- Refresh Swift references faster in watch mode after editing several functions in the same file,
  including changes that insert or delete lines.
- Reuse Swift references and update line and column numbers after eligible comment and spacing
  edits.
- Index Swift unit and UI tests in simple XcodeGen applications. Resolve local calls inside
  initializers, negations and sums.
- Trace calls to functions returned or yielded by local pytest fixtures, including tuple unpacking.
- Build a local Swift call graph and inspect it offline with `--safe`.
- Configure shared or project-local Swift compiler modules and an optional shared directory.
  Generated packages reuse detailed modules for indexing by default. Set `optimize_modules` to
  `false` to restore the default compiler flags.
- Query Swift sources in simple XcodeGen projects through a private package in `.codegraph/swift/`.
- Refresh older global and project settings templates on first use while keeping active values.
- Show progress for settings, skill installation, indexing and server startup during `init`.
- Configure language server idle timeouts globally or per project. Rust defaults to 30 minutes,
  TypeScript and Swift to five minutes, and Python to 30 seconds.
- Share one Rust language server across compatible agent sessions in the same workspace.
- Keep the comparison root visible in Python path checks and highlight shared protections in the
  bundled skill.
- Show paired Python call sites, context managers and octal permission arguments in agent effect
  reports. Prioritize key evidence when output is limited.
- Prefer indexed queries in the bundled skill and suggest a retry for conflicting index flags.
- Allow metadata-only safe query diagnostics with `CODEGRAPH_JOURNAL_SAFE=1` and local journaling.
- Combine global and project exclusions. Skip Python virtual environments and generated caches.
- Share one watcher across terminals, editors and hooks. Add `status` and `stop`.
- Replace `index --watch` with `start --foreground`. Configure hook inactivity in minutes.
- Stream versioned JSON Lines for editors with `start --foreground --events` or `start --events`.
- Report indexing progress and watch readiness in the terminal.
- Show Python guards, shared helpers and recovery paths in `impact --effects`.
- Surface indirect Python lambda paths when a local function or constructor invokes its first
  argument.
- Show callback candidates in outgoing calls with `callees --include-possible`.
- Distinguish calls inside Python lambdas from passed functions and eager default arguments.
- Index JavaScript functions exported through CommonJS assignments.
- Check local setup with `doctor` and manage the bundled project skill with `skill install|update`.
  Use `init --no-skill` to skip it.
- Resolve module-qualified Python functions and local multiple inheritance.
- Invalidate Python semantic data on dependency and virtual environment changes.
- Identify more Python file, network, database and subprocess operations with `--effects`.
- Inspect Python decorators and awaited calls, trace named lambdas and flag callback candidates.
- Trace Python class methods, single inheritance, super calls and simple local instances.
- Follow Python module aliases and explicit package re-exports across local files.
- Save Python function references and calls during indexing for offline queries.

### Changed

- Require an explicit command and `enabled = true` per language server. Fall back to syntax when a
  server is disabled, missing or unavailable. Keep the syntax watcher running on errors.
- Group analyzer defaults by language and move server options into separate `-lsp` sections. Project
  templates inherit the global mode and fallback settings.
- Default Rust, Python, JavaScript/TypeScript and Swift to syntax analysis with dynamic fallback
  disabled. Select indexed or dynamic explicitly to enable language servers.
- Keep watching after `start` until the terminal closes. Release idle language servers
  independently.
- Bundle the revised Codegraph skill for checking conditions, state changes and recovery.
- Group repeated evidence and Python effects in agent output. Reuse identical flows across targets.
- Enable agent mode in newly created global settings. Projects inherit it unless overridden.

### Removed

- Stop automatically loading or importing `servers.toml` for global and project settings.

### Fixed

- Keep watchers alive during invalid settings edits and preserve pending server retries.
- Preserve inline server settings during migration. Report truncated DOM links and merge event
  references with direct references.
- Correct Rust module paths, Python metaclass handling, Swift numeric overloads, Dart imports and
  receivers, TypeScript assignments and loop bindings, and Tauri command shadowing.
- Wait for generated Swift packages to finish indexing before looking up definitions.
- Wait for SourceKit-LSP indexing before Swift reference and call queries to avoid missing early
  results.
- Refresh stale indexes before routing named call tree queries. This prevents false partial results
  when all callers are tests and the language server is unavailable.
- Resolve Rust inline imports, Python loop bindings and linked callback definitions.
- Retry incomplete semantic warmup and report ambiguous workspaces without skipping other languages.
- Respect workspace roots, server search paths and idle limits during background enrichment.
- Honor excluded Python callbacks and invalidate saved call trees when global rules change.
- Keep existing watcher clients reachable after initialization and reject session commands in safe
  mode.
- Refresh affected references for isolated edits and recheck the full language on ambiguity.
- Reuse compatible language servers between edits in the project watcher.
- Retry failed index updates before closing idle sessions and preserve pending changes.
- Point incomplete coverage warnings to skipped file examples in `codegraph index --status`.
- Keep reference coordinates and readable snippets when another source becomes unavailable.
- Distinguish failed graph lookups from empty results. JSON reports include a status.
- Count summarized test callers as matches in the query journal.
- Reserve context for focused symbols and honor the compact batch budget in live queries.
- Keep valid results when source context for a dependency is unavailable.
- Respect local Python constructor bindings and encoding declarations with editor options.
- Refresh saved links when hidden Cargo or package metadata changes, including during polling.
- Resume interrupted skill updates and ignore unsafe saved call tree files.
- Keep settings sections active and explain duplicate options without printing private values.
- Correlate LSP errors by operation and retry transient read failures within the request deadline.
- Include Python call sites omitted by reference lookup when the server confirms the definition.
- Collapse duplicate Python call sites from overloads while preserving separate calls.

## 0.2.0 — 2026-12-18

### Added

- Use `cg` for compact text queries with an estimated 2,000-token budget. Add `--agent` for source
  excerpts or set `agent = true` in your configuration.
- Inspect possible writes, state changes and other operations with `impact --effects`.
- Save Rust and JavaScript/TypeScript function references and calls for offline queries. Check
  coverage with `index --status` or skip servers with `index --syntax-only`.
- Use `--safe` for static analysis without external tools and `start --enrich` to warm impact trees.
- Trace Rust trait implementations, enum variants, callbacks and calls in common macros.
- Exclude files and folders from project discovery, graph construction and live results.
- Enable local error logs or a query journal with optional answers and configurable retention. The
  journal reports depth boundaries separately from incomplete output.

### Changed

- Run `codegraph init --index-only` to migrate `servers.toml` to `config.toml`. Legacy settings
  remain readable. Error logs now stay under `.codegraph/logs/` and ignore old directory overrides.
- Share repeated calls and excerpts across targets. Suggest ranked locations on lookup errors and
  show owner corrections for uniquely matched methods.
- Reuse saved trees across unrelated edits, synchronize open files and release idle servers.

### Fixed

- Retain resolved evidence when a server fails. Use `--rpc-timeout` to bound individual requests.
- Respect nested ignore rules and inherited TypeScript path mappings.

### Security

- Require explicit workspace trust for automatic project TypeScript discovery. By default, Codegraph
  looks for TypeScript 7 or later on PATH.
- Reject symlinked, non-regular and oversized index snapshots.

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
