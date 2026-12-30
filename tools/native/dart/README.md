# Dart Native

Build the optional worker with a Dart 3.14 SDK and Python 3. The Dart SDK in Flutter also works.
From the Codegraph root, run the following commands.

```sh
cargo build --locked --release
sh tools/native/dart/build.sh
```

The script resolves the locked dependencies, compiles a standalone executable and runs its
integration test. Supply a directory as the first argument to override the output location. Keep
`LICENSE-dart` with the distributed binary. Install the worker beside `codegraph` or in the adjacent
`libexec` directory. An absolute `CODEGRAPH_NATIVE_DART` overrides discovery.

Codegraph passes the SDK root in `DART_SDK` and the selected project-relative paths as a JSON array
on standard input. The worker accepts `--graph ROOT` and returns NativeGraph v3 on standard output.
It visits resolved libraries once, including parts, and keeps targets inside the selected files. An
analysis error marks the file as partial. The worker does not run Pub or an LSP server during
indexing.

See [Dart and Flutter](../../../docs/servers.md#dart-and-flutter) for settings and limits.

For a project watcher, `--watch ROOT` accepts one selection per line and emits one complete graph
per line. EOF closes the session. The worker compares selected file contents with the last resolved
sources. It applies changes to each analysis context and revisits affected libraries and their
parts. A different selection rebuilds the contexts and file IDs.

Codegraph opts into incremental replies with `CODEGRAPH_DART_DELTAS=1`. The first selection returns
a full version 3 graph with a revision. An empty request array then reuses that selection. A patch
names the base revision and the indices of all files to replace, including callers and files whose
last definition disappeared. The workspace omits the file list and keeps the original indices. A new
selection or an expired context produces another full reply. Legacy clients and single requests keep
the full graph protocol.

In incremental mode, the worker keeps source positions and declaration offsets for later patches. It
releases the sent call and definition records. The analyzer has a 4 MiB memory cache in front of a
private disk cache. Rust supplies the directory and a namespace for the worker, SDK and package
configuration. Only linked summaries from 4 KiB through 32 MiB including framing at the upper limit
qualify. The disk cache evicts the oldest entries at 96 MiB or 2,048 files. Missing or damaged
entries fall back to analysis. These limits do not cap the Dart heap.

After five seconds without requests, the worker releases the linked library context for SDK
consumers. This drops Flutter and Dart elements together while retaining file dependencies. A new
request resolves the required transitive imports again. Shorter whole-context timeouts take
precedence. The store, driver and scheduler use implementation classes from the pinned analyzer
package. Verify those imports and the memory tests on upgrades.
