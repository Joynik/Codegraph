# Codegraph modules

The root package builds `codegraph` and `cg`. Its library preserves the original imports for
`Index`, `graph`, discovery and source access. Each workspace package has a local path and a version
requirement. A build uses the checked-out sources and the workspace lockfile.

## Ownership

| Package under `crates/` | Responsibility |
| --- | --- |
| `api` | Language descriptors, policy, receiver types, inference facts, relations and Native wire types |
| `languages` | Registry shared by discovery, CLI validation and parser selection |
| `rust`, `python`, `typescript`, `swift`, `dart`, `html`, `css` | Grammar selection, extensions, workspace markers and dependency files |
| `syntax` | Coordinates, lexical operations and grammar-independent tree traversal |
| `parser` | Parser selection, time limits, delegated recovery and source evidence |
| `frontend` | Analyzer contract, scopes, calls and shared relation emission |
| `facts` | Serializable language and bridge records |
| Each `*-syntax` | Language-specific lowering and extraction from a shared tree |
| `model` | Persisted records, positions, display names and serialization |
| `core` | Graph, scoped lookup, reverse traversal, inference rounds and ordered publication |
| `project` | Source discovery, exclusions and test paths |
| `manifests`, `*-project` | Optional Cargo, Swift, TypeScript and Dart project readers |
| `state` | Private workspace directories |
| `ipc` | Bridge contracts, evidence selection and link resolution |
| `analysis` | Provider registration, pipeline, index adapter and public graph facade |
| `rust-semantics` | Cargo scopes, macros, traits, dispatch, type inference and build commands |
| `python-semantics` | Local imports, effects, class hierarchy, flow and calls |
| `typescript-semantics` | JS and TS file lookup, JSX expressions, callback flow and calls |
| `swift-semantics` | Visibility, target membership, signatures, overloads and flow |
| `dart-semantics` | Libraries, Flutter callbacks, provider types and flow |
| `web-semantics` | Document resources and embedded analyzers |
| `html-semantics`, `css-semantics` | Document and stylesheet collection |
| `dom`, `script-bindings` | DOM linking and shared script binding recognition |
| `semantic-layer` | Semantic records, checksums, atomic publication and call overlays |
| `native-client` | Bounded worker execution with the shared Native protocol |
| `rust-native-adapter` | Rust source selection and validation of worker locations |
| `storage` | Filters, index generations, validation, atomic writes and incremental updates |
| `bridge-tauri`, `bridge-ffi`, `bridge-build`, `bridge-dom` | IPC, endpoint matching, artifacts and document selector matching |
| `lsp` | Process ownership, transport, timeouts, cancellation and workspace mapping |
| `server-policy`, `*-lsp` | Probe policy, server setup and language-specific workspace preparation |
| `watch` | Filesystem notifications, coalescing, settings and polling |
| `cli` | Command parsing, analysis policy and progress events |
| `query` | Read-only traversal, supplied policy, output and optional probes |
| `application` | CLI entry point, sessions, workspace selection, analyzers and result budgets |
| `output` | Render borrowed rows for standard, compact, agent and JSON output |

## Analysis pipeline

The arrows show how work and results move through the system. Dashed paths require an optional
adapter. Cargo resolves the packages at build time.

```mermaid
flowchart TB
    CLI["cli · commands and flags"] --> A["application · workspace and policy"]
    W["watch · coalesced edits"] --> A
    A -->|index or refresh| S["storage · snapshot validation"]
    S -->|changed files| P["project · parser · languages"]
    P --> F["frontend · language syntax and facts"]
    F --> R["analysis · provider registry"]
    R --> C["core · resolve calls in rounds"]
    L["Language semantics and bridges"] -->|rules and evidence| R
    C -->|publish through storage| G["Project snapshot"]
    A -.->|indexed or dynamic| LS["lsp · server policies"]
    A -.->|explicit Rust index| N["Rust Native worker"]
    LS -.-> E["semantic-layer · saved evidence"]
    N -.-> E
    A -->|query| Q["query · graph traversal"]
    G --> Q
    E -->|validated results| Q
    Q --> O["output · text and JSON"]
    classDef localFlow fill:#dbeafe,stroke:#2563eb,color:#172554
    classDef extra fill:#d1fae5,stroke:#059669,color:#064e3b
    class S,P,F,R,C,L,G localFlow
    class LS,N,E extra
```

### Follow an edit

The [shared worker](../crates/application/src/session/shared/worker.rs) coalesces changes through
`watch`. [Storage](../crates/storage/src/index.rs) checks the previous snapshot and reuses unchanged
records. Workspaces share one immutable input snapshot per refresh. A later pass reads the next
generation. An unrelated edit can leave an idle language server asleep.

The [registry](../crates/analysis/src/graph/registry.rs) prepares compilation units before call
resolution. It passes artifact evidence to the FFI linker after resolution. The
[IPC registry](../crates/analysis/src/bridges.rs) separately matches Tauri calls to handlers.
Document analysis links page elements, script selectors and CSS rules.

### Follow a query

For `cg callers exampleFunction`, Application selects a workspace and effective mode. The
[semantic reader](../crates/application/src/query/semantic.rs) checks saved evidence against the
current inputs and settings. [Query](../crates/query/src/lib.rs) walks incoming edges. Application
supplies policy and renders results through [Output](../crates/output/src/lib.rs).

- `syntax` uses local rules. `indexed` can add current saved evidence without live requests.
- `dynamic` can verify missing sites with a server and save supported answers. An opt-in
  [watcher fallback](servers.md#analysis-modes) can select this mode for an indexed language.
- [Rust Native](#optional-native-analysis) publishes an independent graph. The host checks worker
  coordinates and maps workspace-local IDs before publishing.

### Linking and extension points

Core accepts a static `Pipeline`. It sorts files, assigns local IDs, builds lookup tables, collects
destinations against a borrowed snapshot and publishes each round in order. The default registry
prepares language and bridge indices, selects a resolver and constructs borrowed type rules. It
completes interop links after the last round. Syntax mode uses these local semantic rules without
starting a server. The application calls `graph.link()` through the Analysis facade.

### Add a language

1. Define the grammar, extensions and workspace markers in the provider. Register it in
   [the catalog](../crates/languages/src/lib.rs). Forward the feature through the host packages.
2. Lower syntax nodes to positioned facts in the language syntax package. Add shared records to
   `facts` only when needed. Check compatibility before changing persisted records in `model`.
3. Implement the [Analyzer hooks](../crates/frontend/src/lib.rs) in the semantics package. Register
   one analyzer per enabled grammar. Keep Core independent of parsers and providers.
4. Connect optional project readers through `manifests`. Supply server policy in the language LSP
   package. Test the syntax profile without a server and the LSP profile with an explicit command.
5. Verify ownership with `cargo tree --locked -p codegraph-core` and `cargo test --test modules`.
   Check discovery and indexing with the [selective builds](#selective-builds).

The shared LSP client supports all seven providers. A syntax-only build omits the corresponding LSP
adapters. The application coordinates discovery and calls server-specific hooks for workspace
preparation. The watcher calls application hooks to check dependencies and update the graph. Only
the host publishes snapshots. Graph IDs are local to a snapshot.

## Selective builds

The default executable includes all seven providers. TypeScript also handles JavaScript. Select a
subset at the product root.

```sh
cargo build --locked -p codegraph --no-default-features --features rust,python
cargo tree --locked -p codegraph --no-default-features --features rust
cargo build --locked -p codegraph --no-default-features --features rust-syntax,python-lsp
cargo build --locked -p codegraph --no-default-features --features rust-native
```

Each language has a syntax profile and an LSP profile. Dart, Rust and Python also have Native
profiles. The `-syntax` profile includes the local analyzer. The `-lsp` profile adds the language
server adapter. The `rust-native` profile adds the worker adapter to local Rust analysis. Cargo
combines these profiles when you select more than one. The plain language name selects the complete
set of adapters for that language. If a build omits an LSP adapter, configuration cannot enable it.
Local queries still work.

The CLI and discovery use the selected grammars. Settings can still contain other known languages.
Reindex after switching feature sets. HTML needs CSS and TypeScript enabled to analyze embedded
styles and scripts. Use the full workspace for integration tests. Cargo combines features across
selected packages. The catalog retains known settings names across builds. Language providers select
the configuration files that discovery should include. A configured command alone does not start a
server.

Run `python3 scripts/check-language-matrix.py` with Python 3.11 or later to check the CLI with every
nonempty subset of default languages. It also checks the resolved Cargo tree for missing or
unexpected providers. It includes 17 additional checks for split profiles and mixed builds. Use
`cargo test --test selection` with the same feature flags for runtime coverage of discovery and
snapshot versions.

## Development and versions

1. Synchronize the existing module branch with the integration revision before editing its package.
2. Change the owning package. For a language, register its provider in `languages` and implement the
   Syntax operations that produce its facts. Add the graph adapter and a fixture covering the new
   language. Keep graph traversal and publication outside the parser.
3. Check the package independently with `cargo test --locked -p codegraph-rust-syntax`, replacing
   the package name as needed. Run the relevant root integration tests too.
4. Run `mise run check` and `cargo test --locked --workspace`. Verify that a full refresh and an
   incremental edit produce equivalent relations. Check both executables and structured output.
5. Integrate the checked commit. Keep the product version in the root manifest. Each module owns its
   package version. Update affected version requirements and lockfiles when releasing a module. The
   snapshot tracks the versions of local packages used by Analysis. The build script follows local
   dependencies and explicit `dep:` entries under language features. Keep the same feature names
   when forwarding optional dependencies. The server profile and Native client also include their
   package versions. A refresh rebuilds snapshots with missing or incompatible versions.

Before 1.0, use a minor version for new features and incompatible changes. Use a patch version for
compatible fixes. Bump the storage format when changing persisted layouts or invalidating old facts.
Update bridge rule versions when their evidence changes. Change the Native protocol version when the
wire contract changes. The CLI always reports the product version.

### Cache compatibility

| Change | What to check |
| --- | --- |
| Selected analyzers or grammar versions | [Package inventory](../crates/analysis/src/build.rs) and [registry](../crates/analysis/src/graph/registry.rs) |
| Compilation links or Tauri evidence | Build rule version or the affected IPC rule version |
| Stored record layout | [Storage format](../crates/storage/src/index.rs) and migration by reindexing |
| Server inputs or recovered files | Workspace settings, language source keys and skipped paths |
| Native worker contract | Protocol version, adapter and worker lockfile |

Test an upgrade with an unchanged project first. Open the previous snapshot, run `codegraph index`
and compare the resulting links with a fresh build. Then edit a source file and repeat the
comparison through the watcher. Refresh Native explicitly.

## Provider interfaces

The grammar descriptor supplies server defaults, discovery rules and receiver matching. Source hooks
select evidence, module qualifiers, test scopes, preparation and recovery. The application
orchestrates sessions. Server policies select queue ownership, startup dependencies and environment
keys. Swift owns edit validation and revision translation. The shared layer owns stored coordinates.

The `Analyzer` interface supplies optional contract, ambiguity, dispatch and flow hooks. Language
providers register configuration files, incremental edit rules and tool identities. The LSP policy
supplies optional lifecycle callbacks. Application owns timeouts, cancellation, query budgets and
publication. Typed slots in `facts` are compiled only for their consumers.

Language semantics extract positioned endpoint evidence. Build and FFI passes consume that evidence
in the ordered graph registry. Register IPC rules in `analysis/src/bridges.rs`. Only bridges that
contribute to live call trees should invalidate those trees. Resolved FFI and build relations use
graph passes after extraction.

Library callers import `codegraph::graph::MatchesTarget` for qualified method lookup. Use
`codegraph::TestScopes::parse(path, text)` to select the test rules for a source file.

## Optional Native analysis

```text
Application -> provider registry -> Native client -> language worker
      |                                  |                |
      +-> Storage <- validated graph <---+----------------+
              |-> Core and bridges -> Query
```

The [Rust worker](../tools/rust-native/README.md) supplies definitions, resolved targets and
unresolved sites. Tree-sitter supplements structural facts for bridges, imports and types. Static
references cover calls and IPC. The worker exits after publishing its response. Native uses a
separate snapshot keyed by provider and environment. A changed snapshot requires a new provider
graph. Concurrent writers serialize on that snapshot. A static query warns on stale data and uses
Syntax if no snapshot exists. Dynamic Native refreshes on demand. Missing or invalid workers fall
back to Syntax. A partial Cargo workspace is reported separately.

Graph protocol 3 keeps local file IDs scoped to each workspace. For a call into a peer workspace the
worker returns the call site, a project-relative target path and one-based line and Unicode column.
Storage maps these coordinates to definitions across the same provider before linking. Unknown and
excluded targets remain unresolved. The host accepts protocol 2 for local links. The Native client
bounds dependency commands. The language adapter selects the package manager, checks dependencies
and reports the failure category without echoing registry URLs.

After a complete provider exits, Storage can process files in up to four threads. The reader
enforces the input budget in path order. Each worker reuses a parser. Storage merges results in the
original order and reruns the linkers. The watcher releases the worker pool after the pass.

The optional `structure` file beside a Native snapshot stores local observations before linking. It
has a 64 MiB limit. Storage checks file stamps, analyzer and bridge versions, and the checksum
before reuse. Missing or damaged data triggers fresh extraction. The cache never supplies Native
call targets. Syntax-only snapshots retain their existing incremental update path.

The [Dart worker](../tools/native/dart/README.md) uses a pinned analyzer package. Build it with
`sh tools/native/dart/build.sh` after compiling the CLI. The `dart-native` feature selects the host
without Dart LSP. A worker invocation accepts the file list through standard input and emits one
NativeGraph workspace. A new SDK path, SDK metadata or changed dependency inputs invalidate the
saved graph.

Release archives include `codegraph-native-dart`, `codegraph-native-python` and
`codegraph-native-rust`. The [Python worker](../tools/python-native/README.md) uses ty with one
Python root per invocation. The `python-native` feature selects its host without Python LSP.

For Rust source builds use Python 3.12+ and run these commands from the repository root with the
default Cargo target directories.

```sh
cargo build --release --locked
python3 tools/rust-native/upstream.py prepare --fetch
cargo build --release --locked --manifest-path tools/rust-native/Cargo.toml
cp tools/rust-native/target/release/codegraph-native target/release/codegraph-native-rust
```

The host checks the executable directory and the installation prefix’s `libexec` directory. Set
`CODEGRAPH_NATIVE_RUST` to an absolute trusted executable path to override discovery.

The legacy [Rust Native package](../tools/ra-native/README.md) has a separate lockfile and release
build. It provides the `codegraph_rust_native` library and the `codegraph-ra` worker. The default
build excludes the rust-analyzer dependency tree.

Use an absolute worker path with `--rust-native` on trusted projects. Indexing may execute Cargo
build scripts and procedural macros. The host sends direct Rust call sites and declaration
coordinates in one request, validates the returned destinations and rechecks the source generation.
Callers, callees and impact can read the saved overlay with the same option. A cache miss preserves
Syntax. The legacy overlay has no dynamic queries, watcher updates or reference index.

After changing shared dependencies, check both lockfiles. Run the worker test separately.

```sh
cargo test --release --locked --manifest-path tools/ra-native/Cargo.toml
```
