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
| `syntax` | Parsing, recovery, coordinates and common lexical operations |
| Each `*-syntax` | Language-specific lowering and extraction from a shared tree |
| `model` | Persisted records, positions, display names and serialization |
| `core` | Graph, scoped lookup, reverse traversal, inference rounds and ordered publication |
| `project` | Source discovery, exclusions, test paths and manifest readers |
| `analysis` | Default pipeline, registration, shared syntax traversal and public graph facade |
| `rust-semantics` | Cargo scopes, macros, traits, dispatch, type inference and build commands |
| `python-semantics` | Local imports, effects, class hierarchy, flow and calls |
| `typescript-semantics` | JS and TS file lookup, JSX expressions, callback flow and calls |
| `swift-semantics` | Visibility, target membership, signatures, overloads and flow |
| `dart-semantics` | Libraries, Flutter callbacks, provider types and flow |
| `web-semantics` | Embedded HTML, CSS and script facts joined through DOM evidence |
| `storage` | Filters, index generations, validation, atomic writes and incremental updates |
| `bridge-tauri`, `bridge-ffi`, `bridge-build`, `bridge-dom` | IPC, endpoint matching, artifacts and document selector matching |
| `lsp` | Process ownership, transport, timeouts, cancellation and workspace mapping |
| `rust-lsp` | Initialization policy and failed startup reuse for Rust |
| `watch` | Filesystem notifications, coalescing, settings and polling |
| `cli` | Command parsing, analysis policy and progress events |
| `query` | Application entry point, sessions, workspace selection, analyzers, graph traversal and result budgets |
| `output` | Render borrowed rows for standard, compact, agent and JSON output |

## Analysis pipeline

```text
Storage -> Analysis -> Project and language passes -> Core -> Model -> API
                |                                      |
                +-> Bridges                            +-> API
```

Core accepts a static `Pipeline`. It sorts files, assigns local IDs, builds lookup tables, collects
destinations against a borrowed snapshot and publishes each round in order. The default registry
prepares language and bridge indices, selects a resolver and constructs borrowed type rules. It
completes interop links after the last round. Syntax mode uses these local semantic rules without
starting a server. The application keeps `graph.link()`.

Add a language in its provider, syntax and semantics packages. Register it in `languages` and
`analysis/src/graph/registry.rs`. Wire extraction into the shared traversal and teach `project`
about any new manifests. Shared traversal still handles declarations, callback sites and structural
relations across grammars. Add stored data to `model` only when existing records cannot express the
evidence. Keep Core independent of parsers, providers and bridges. Verify with
`cargo tree --locked -p codegraph-core` and `cargo test --test modules`.

The shared LSP client serves all seven languages. Server discovery and workspace-specific
preparation remain in the application. The watcher calls application hooks to check dependencies and
update the graph. Only the host publishes snapshots. Graph IDs are local to a snapshot.

## Development and versions

1. Start a module branch from the current integration revision. Synchronize an existing branch
   before changing its package.
2. Change the owning package. For a language, register its provider in `languages` and implement the
   Syntax operations that produce its facts. Add the graph adapter and a fixture covering the new
   language. Keep graph traversal and publication outside the parser.
3. Check the package independently with `cargo test --locked -p codegraph-rust-syntax`, replacing
   the package name as needed. Run the relevant root integration tests too.
4. Run `mise run check` and `cargo test --locked --workspace`. Verify that a full refresh and an
   incremental edit produce equivalent relations. Check both executables and structured output.
5. Integrate the checked commit. Keep the product version in the root manifest. Each module owns its
   package version. Update affected version requirements and lockfiles when releasing a module. A
   change to the package version alone does not invalidate stored data.

Before 1.0, use a minor version for new features and incompatible changes. Use a patch version for
compatible fixes. Bump the storage format when changing persisted layouts or invalidating old facts.
Update bridge rule versions when their evidence changes. Change the Native protocol version when the
wire contract changes. The CLI always reports the product version.

## Optional Native analysis

The [Rust Native package](../tools/ra-native/README.md) has a separate lockfile and release build.
It provides the `codegraph_rust_native` library and the `codegraph-ra` worker. The default build
excludes the rust-analyzer dependency tree.

Use an absolute worker path with `--rust-native` on trusted projects. Indexing may execute Cargo
build scripts and procedural macros. The host sends direct Rust call sites and declaration
coordinates in one request, validates the returned destinations and rechecks the source generation.
Callers, callees and impact can read the saved overlay with the same option. A cache miss preserves
Syntax. Native has no dynamic queries, watcher updates or reference index.

After changing shared dependencies, check both lockfiles. Run the worker test separately.

```sh
cargo test --release --locked --manifest-path tools/ra-native/Cargo.toml
```
