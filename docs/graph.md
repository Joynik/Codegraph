# Local source index

Run `codegraph index --root .` at project startup to prepare the index. It prints a summary and
exits. Use the same project root for queries. The CLI starts its own index worker in the background
when the index is missing, corrupt or stale. Concurrent queries share one automatic index build per
cache directory. Named `callers`, `callees` and `impact` queries wait for an existing stale snapshot
to refresh before routing. Other queries continue with ordinary scans when necessary. With
[live access](queries.md#choose-the-evidence-source), `--no-index` bypasses both reading and
refreshing the index. It does not force a server in Syntax or Indexed mode. Run
`codegraph init --index-only` to create a persistent project index without starting servers.

The index filters candidate files from the [compiled providers](modules.md#selective-builds). The
default build covers Rust, Python, Swift, JS/TS, Dart, HTML and CSS. Codegraph verifies matches in
source and routes calls through the graph or language server. JavaScript uses the TypeScript server
and `--lang typescript`. A compatible TypeScript installation is needed only for TypeScript server
requests.

Queries check source paths and metadata. Only the indexer checks Git HEAD. See
[discovery rules](servers.md#project-exclusions) for ignored and excluded files. Use
`codegraph start --foreground` for continuous monitoring until Ctrl+C. Only changed or new files
need fresh filters. The worker replaces the entire snapshot atomically under a writer lock. After
initialization, `.codegraph/cache/` holds paths, metadata, call graphs, Tauri edges and binary
filters. Treat these as sensitive project data. Without initialization, the OS can evict the
temporary `codegraph-index-v*-*` cache.

For a qualified target such as `Example.save`, the first indexed query waits for the syntax
snapshot. Routing prefers an exact owner and method over unrelated declarations of `save`. If
several workspaces define the same method, specify a language, root or position.

## Semantic coverage

With LSP enabled, explicit indexing and startup save checksummed layers by workspace and language.
Rust, Python, JS/TS and Swift can record function positions, references and calls. Swift coverage
can be partial. [Dart](servers.md#dart-and-flutter) probes call sites. Its saved references cover
resolved calls and callbacks. [HTML and CSS](servers.md#html-and-css) use resource evidence such as
document links and CSS properties. Each file has a 48 MiB limit. The CLI checks source metadata and
server settings before reading the layer. With a current layer, a local function query uses the
graph, including exact indexed positions. Use `--no-index` for other symbols, external targets and
live dispatch checks when the [analysis mode](servers.md#analysis-modes) permits LSP. Automatic
source refresh and `init --index-only` only build syntax. Run `index` to refresh semantics.

In `dynamic` mode, a live query can add verified local edges to the graph. The CLI stores these
additions separately from the full layer. It checks source and server versions again before
publishing. A change invalidates the additions for that language. A complete `refs` response at a
declaration covers only that function. Codegraph can probe up to 12 unresolved or conflicting calls
per reference lookup. External targets, ambiguous results and truncated responses can require
another live query. Queries with `--no-index` never update the graph.

`index --status` shows `dynamic_calls` and `dynamic_reference_targets` when current additions exist.
The full index can still be stale or missing. Swift keeps its coverage warning.

The Codex network restriction flag separates live language server sessions. A change to that flag
alone does not invalidate saved semantic layers or call trees. Changes to compilation settings such
as `RUSTFLAGS` still invalidate them.

Run `codegraph index --status` for confirmed direct sites, distinct directed pairs and callbacks.
These counts exclude unresolved calls and external definitions. A null reference count means the
server did not advertise reference support. Unreadable or skipped files reduce coverage. The first
five skipped paths appear only in the status report. Change `CODEGRAPH_PARSE_TIMEOUT_MS` to adjust
the per-file parse deadline (10–60000, default 2000). Use `relations implements-method` to list Rust
method implementations and `impact ExampleTrait.example_method --include-possible` for candidate
implementations.

For Python, use `relations decorator await` to inspect decorators and awaited calls. The graph
follows explicit package re-exports, local instances and multiple inheritance when the base classes
are known in the same file. Use `--include-possible` for callback candidates. Dynamic dispatch can
require a live `--no-index` check.

For pytest, the call graph follows a nested function returned or yielded by a fixture in the same
file. A test can call it directly or unpack it from a flat tuple under a different name. Use
`callers database.run --tests` to include test sites. These are syntax edges. The graph skips
ambiguous returns and reassigned names. It does not trace fixtures from plugins or `conftest.py`.

Codegraph checks Python lock files and virtual environment metadata, including changes to the
site-packages directory and directly imported Python modules in known search paths. For dynamic
imports or dependencies outside those paths, use a fresh `--no-index --idle 0` query.

## Rust Native and cross-language evidence

[Native indexing](modules.md#optional-native-analysis) saves direct Rust calls separately from LSP
results. A query with the same worker path can use the overlay if the source and worker profile
still match. Look for `nativegraph` in full output or `n` in compact output. Missing Native evidence
leaves the local graph available. Native does not supply a reference index.

The [analysis pipeline](modules.md#analysis-pipeline) resolves compilation units before calls. It
then uses artifacts to match process and native endpoints. Inspect
`cg relations compiles embeds launches` for build evidence and `cg relations interop` for data
exchange and native symbols. These relationships do not guarantee a runtime call. Follow
[Tauri](#tauri-command-graph) and [DOM](servers.md#trace-a-script-through-the-dom-to-css) links with
their own queries.

## Reading the index summary

A fresh build prints `symbols` for indexed definitions with bodies. `calls` counts resolved call
sites, including JSX renders. `pairs` counts distinct directed caller and callee pairs. Two calls
from the same function to the same target add two sites and one pair. Recursion contributes one
pair. `callbacks` counts resolved function arguments and JSX handler candidates separately. Passing
a function does not prove it runs. These counts include tests and exclude Tauri bridges and saved
LSP trees. A current snapshot reports `updated=0` without decoding the graph.

## Configuration and structural relationships

Use [relations](commands.md#relations) for declarations, import and export sites, type uses,
inheritance and implementations. These records describe source syntax. They do not establish runtime
dispatch. A file-level configuration record points to the start of the file.

The index tracks common Cargo, Python, JavaScript, formatting and build manifests, Tauri settings,
selected JSON and TOML configurations and GitHub workflow YAML. It stores paths and metadata. Only
TypeScript and JavaScript path mapping requires configuration contents. The nearest `tsconfig.json`
or `jsconfig.json` supplies local `baseUrl` and `paths` rules, including comments and trailing
commas. Single-target mappings are resolved inside indexed files. Inherited settings, multiple
fallback targets and ambiguous paths may require the language server. The CLI rechecks configuration
metadata even when no source file changed.

## Hybrid call graph

Tree-sitter parses changed files using the selected language grammars. A shared graph records
functions, methods, named components, calls and JSX renders. It relinks unchanged callers after a
file moves or changes. Languages stay separate unless a bridge supplies explicit evidence.

Swift records functions, initializers, computed properties and calls. The syntax graph reads literal
target paths and dependencies from XcodeGen project.yml, Xcode project.pbxproj and SwiftPM
Package.swift. It checks imports, including @testable, across known targets. For unassigned files it
falls back to source directories. It does not execute manifests, evaluate build settings or enforce
Swift access control. Shared sources and generated targets may remain ambiguous.

Swift ranks candidates by owner, argument labels, defaults and known types. Ties stay unresolved.
The common inference engine follows fields, declared results, tuples and selected collection
operations. Swift also recognizes protocol extensions, inheritance, some View and common SwiftUI
modifiers. These are bounded heuristics. Custom builders and complex generic constraints can require
SourceKit. Use `relations parser-recovery` or `relations parse-error` to inspect retries and
incomplete parses. A retry preserves byte offsets and must parse without errors.

Use `index --syntax-only` and `callers Type.method --safe` to inspect it without SourceKit. Swift
reference and call results can be incomplete. For supported XcodeGen layouts, SourceKit can resolve
calls across the application and its unit and UI test targets. Other test files still contribute
syntax facts. For Swift, the semantic layer stores references for potential call targets. Computed
properties can contain calls but are not queried as methods. Other symbols use live lookup.

After ordinary Swift line comments or indentation changes, Codegraph can reuse saved references and
update their line and column numbers. It checks token boundaries and matches each affected location
to a declaration or call. If a check fails, Codegraph requests fresh data from SourceKit. The first
index after upgrading rebuilds the snapshot.

With `codegraph start`, a running Swift server can also update references after edits within
multiple function bodies in the same file. Codegraph synchronizes the documents with SourceKit and
checks names in both versions of each body, including functions assigned to variables. It reuses
unaffected references only when the saved and current file versions match the edits.

Codegraph tracks the line shift after each changed body, even if the file keeps its original line
count. Codegraph updates each end of a reference independently, even when both files change.
Signature changes, unsupported syntax, missing source buffers or a server without synchronization
support trigger a full semantic refresh. The worker keeps up to 8 MiB of previous Swift source text
in memory for this check.

```sh
codegraph index
codegraph callers ExampleClass.exampleMethod --depth 1
codegraph callers exampleFunction --depth 2
codegraph impact ExampleClass.exampleMethod exampleFunction --depth 6 --max-results 100
```

With [current semantic coverage](#semantic-coverage), local function queries can run offline.
Otherwise, named call trees try the syntax graph. Unresolved calls may need a live server. In
Dynamic mode, use `--no-index` for a direct server check.

TypeScript and JavaScript resolve literal awaited imports, React lazy components, named exports
selected by a lazy loader, memoized callbacks and simple methods returned by custom hooks. The type
pass uses annotations, class fields, collection elements and awaited promise results. Named
Playwright, Vitest and Jest tests own their callback bodies. A parameterized test has one definition
per declaration. Inline JSX handlers keep their enclosing caller. Use `relations handler` to locate
them and `relations import` for literal dynamic imports.

Forwarded functions passed in JSX props appear with `--include-possible`. A unique candidate can
pass through destructured props and explicit object spreads. Conflicting known targets and cycles
stop propagation. Computed imports and runtime props can still require manual review.

Python follows imported classes, typed parameters, constructor fields, simple factory returns, tuple
unpacking and common collection elements. It computes the C3 method resolution order across files
for inherited methods and zero-argument super calls. Conditional imports apply only inside their
block. Dynamic bases, conflicting assignments and runtime changes can require a server check.

Rust reads Cargo package names, library names and target paths without running Cargo. The indexer
starts separate module trees at library, binary, integration test, example and benchmark roots.
Tests, examples and benchmarks can use development dependencies. It follows declared file and inline
modules, simple path attributes, package imports and chains of re-exports. Local path dependencies
support renamed packages and inherited workspace entries. The resolver checks the destination
manifest and library path against indexed files. Methods in separate impl blocks must resolve to the
same type. Multiple wildcard imports can supply different names. If two imports supply different
declarations for one name, the indexer leaves that name unresolved. The syntax pass does not
evaluate build scripts, features or conditional module selection.

Default trait methods carry the trait name. Simple calls and method chains in common assertion,
formatting and vector macros are static candidates. The indexer does not expand macros. Local
bindings and dynamic dispatch can require server checks.

The Rust syntax pass follows declared return types, constructors returning Self, tuple bindings,
struct fields and method chains. It tracks simple generic substitutions and common Option, Result,
smart pointer and lock operations. A single trait bound or a trait object can lead to a default
method body. This does not identify the implementation selected at runtime. Each receiver search
limits extraction to 24 levels and evaluation to 32 levels or 64 visits. Each function caches up to
2,048 successful expression results per round. The linker tracks which calls depend on unresolved
targets and retries affected callers for at most 32 rounds. Unsupported patterns may need server
resolution.

Rust retains borrow depth for selected bindings and destructured fields. This helps distinguish a
trait implementation on a reference from a method on its underlying value. Visible traits and
argument types can narrow overloaded calls. Nested conversions use the destination container and its
type arguments. A function-local index caches call positions in each linking round. The syntax pass
does not model every borrow adjustment or prove trait coherence.

A later direct argument in the same block can constrain a binding until shadowing or assignment.
Rust uses declared generic defaults and simple const arguments. The indexer does not evaluate
arbitrary constant expressions. It recognizes explicit struct declarations inside qualified or
imported `bitflags!` invocations without executing the macro. Shared Cargo modules retain external
dependencies only when all participating roots agree on their identity.

An explicit enum pattern can identify a payload when its input type is unknown. A concrete
associated return type can resolve inside its implementation. For overloaded `From` and `TryFrom`
conversions, the linker checks the source and destination. A typed binding, return position or
enclosing parameter can supply the destination for `into()`. Explicit result types and `?` also
guide `try_into()`. The linker combines receiver, argument and callback types across modules. It
follows aliases, associated types, selected blanket implementations and custom iterator signatures.
The indexer cannot prove all generic bounds, expand procedural macros or inspect external dependency
sources outside the index.

Rust tracks items in simple arrays and vectors through loops, iterator searches and reversals. It
can infer closure parameters from common iterator and option methods and follow local closure
results. Named enum fields retain their types in match arms. A block import applies only inside that
block. The indexer limits collection inference to 16 elements or observed writes. It leaves
conflicting item types unresolved.

The syntax pass also follows iterator item types, destructured tuple fields, callback signatures and
simple local type aliases. Rust supports grouped crate imports, parent modules, imported module
aliases and explicit public renames. TypeScript supports relative named re-exports, named default
functions, namespace calls, class field arrows, same-file inheritance and arrow functions wrapped in
an imported React useCallback. Cyclic re-exports stop resolution. Dynamic dispatch, macros, wildcard
exports and conditional builds may be incomplete.

Use `--include-possible` with `callers`, `callees` or `impact` to see callback candidates. A
`callback?graph` row distinguishes passed functions from calls inside anonymous Python lambdas. A
`via-lambda?graph` row appears by default when a local Python function or constructor calls its
first positional argument in the first statement. The lambda body can contain conditions. These
indirect paths do not count as direct calls. Traversal stops there. In regular output a bare arrow
represents a language server result. The `graph` label identifies a local edge, which may include a
saved semantic resolution. The `lspgraph` label marks a call site resolved by the language server.
An index cannot prove runtime execution. Use a larger depth to follow callers beyond a bridge.
Frontend continuation uses known static edges only and skips unparsed modules.

For trait or interface methods, try `codegraph impact Store.save --include-possible`. During full
Rust and TypeScript impact queries, servers with implementation support can return method bodies as
`impl?` leaves. These are possible dispatch targets. Codegraph does not count them as calls. Use
`--no-index` only when the effective policy permits live requests. Package aliases and cross-crate
calls can also require server resolution.

## Selective server checks

For live Rust and TypeScript queries, Codegraph can ask the server for the definition at up to 12
unresolved call sites per target. A unique location must match a function in the current graph. If a
check fails, the target falls back to a full language server query. Indirect references can also
require a full impact query. A confirmed definition does not guarantee runtime dispatch.

### Reverse lookups and saved trees

On first incoming traversal, Codegraph builds reverse lookup tables for the loaded graph. Calls
through aliases use the resolved symbol. Unresolved calls still require verification.

With a current index, Codegraph stores successful local call trees containing LSP-confirmed edges
for `impact`, `callers` and `callees`. Each target has its own entry, so a batch can combine saved
and live targets. The mode, depth, result limit, tests setting, server command and workspace must
match. Codegraph applies formatting and the token budget after lookup. Trees can contain definition
text. Requests with snippets, possible implementations, duplicate targets in a group, or
`--no-index` bypass this cache. Errors, truncated trees and empty results are never saved.

The private index directory holds up to 256 tree files of 256 KiB each. Each write uses atomic
replacement. Metadata changes to sources, manifests, tracked settings or server executables
invalidate old entries. The checksum detects incomplete or mismatched records. Queries by position
also track the selected file under hidden or excluded paths. External dependencies, other files in
ignored directories and changes behind toolchain shims may escape detection. Use
`--idle 0 --no-index` for a fresh LSP check.

See [sessions](sessions.md) for live server reuse and cache invalidation.

## Tauri command graph

Run from the application directory that contains both frontend sources and `src-tauri`. The
standalone query waits for a current index, including on first use. It uses the current executable
for refreshes and does not start a language server.

```sh
codegraph ipc
codegraph ipc example_command other_command --json
codegraph ipc exampleFunction --context 1
codegraph impact ExampleClass.exampleMethod exampleFunction --depth 4
```

`ipc` lists static links by command or frontend function name. Each link includes the call, Rust
function and registration sites. JSON rows carry the destination in `tauri`. The indexer uses
Tree-sitter to parse literal calls through named Tauri imports, including aliases, and to join them
with registered Rust commands. A nested src-tauri directory establishes its own application boundary
even without registered commands. Ambiguous definitions are skipped. Dynamic names, indirect
wrappers, renamed commands, conditional builds and complex module aliases can escape detection.
These are static candidates, not proof of runtime execution.

Indexed `callees` can follow a frontend function through a registered invocation into its Rust
command. The bridge consumes one depth level. Further calls come from the local graph.

Indexed Rust `impact` and `callers` append incoming IPC edges at the next depth when LSP reaches a
command definition. Remaining depth follows frontend callers through the shared graph. Rust `refs`
includes IPC sites when queried at a command definition. Use a file position or `--lang rust` to
disambiguate names. `--no-index` keeps the original language-server-only behavior. Use `ipc` to
check coverage explicitly if the index is unavailable or a workspace is nested.

## Potential effects

`codegraph impact Example.method --effects` follows resolved outgoing calls breadth first. Question
marks indicate syntax candidates. Examples include fs::write, os.remove, fetch, db.query,
localStorage.setItem, app.emit and subprocess.run. A process builder can be discarded before
execution. Receiver names may be shadowed. Unresolved wrappers, aliases, dynamic dispatch and
callbacks can hide operations. No matches cannot prove purity. Effect records omit general argument
values. Rust calls to `write_all` and `persist` can also indicate writes, including writes to
memory.

For Python, `flow?` highlights guards, context managers, writes and exception handlers in source
order. Read `except@20-25` as lines 20 through 25. Agent mode adds selected conditions with
abbreviated calls and masked strings. Path checks can preserve a simple comparison root, such as
`dest.resolve().is_relative_to(root.resolve())`. Literal paths and computed arguments stay masked.
In agent mode, `shared?` pairs the other caller with the original call site when available.
`peer-flow?` describes the other caller separately. `guard?` marks a call used as a Python context
manager. Verify whether it acquires a lock. `folder.chmod@12(0o700)` shows a literal permission
argument. Only recognized positions in `mkdir`, `chmod` and `atomic_write` qualify. Confirm the
receiver and signature in source. When space runs short, agent mode favors direct links, guards,
mutations and recovery over secondary paths. Inspect the cited lines to verify branch conditions and
runtime order. Summaries select up to eight functions, three peers and 16 steps per function.

In agent mode, `delete?12:4,20:4` lists candidate sites for one function and depth. Consecutive
identical steps can share a list of ranges. Each displayed condition stays separate. In a batch,
`flow? #3` reuses the complete flow marked `#3` earlier in the response.

For a target with at least three direct call sites, `source-order?` lists names and line numbers. It
preserves repeated calls and sorts by source position. For more than 32 sites, it keeps the first 24
and last eight with a gap count. Each name uses at most 48 characters plus an ellipsis. Use these
sites to check validation, staging and writes. In Rust, selected steps show simple receivers, direct
`if` and `return` calls and the propagation operator `?` before the line marker. A call such as
`store.update(_,None)?@42` shows a literal identifier `None` in argument position two. Other
arguments stay hidden. This notation applies to at most eight arguments without comments. It does
not prove the meaning of `None` or whether an error occurred. Branches, nested calls, loops and
closures can change runtime order. Verify the source before inferring execution or durable changes.

When several roles appear, `stages?` groups displayed call lines by candidate checks, mutations,
writes and errors. The grouping uses syntax and call names. Verify the receiver and storage
implementation before treating an apparent write as durable.

## Rust variant dispatch

For a unique indexed Rust variant, `impact Action.Variant` reports the declaration, functions with
matching arms and calls inside those arms. `callers` shows dispatchers and `callees` includes arm
calls. `def` shows the declaration. A question mark denotes an unresolved site. With `--effects`,
resolved branch callees seed the effect search. This is syntactic evidence. It covers qualified
unit, tuple and struct patterns with one owner, including alternatives. Aliases, unqualified
patterns, guards and nested patterns can require source inspection.
