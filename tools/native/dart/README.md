# Dart Native

Release builds use Dart 3.14.4 and analyzer 14.8.0. To build locally, use a compatible Dart SDK
(3.13 or later in the 3.x series) and Python 3. The Dart SDK in Flutter also works. From the
Codegraph root, run the following commands.

```sh
cargo build --locked --release
sh tools/native/dart/build.sh
```

The script resolves the locked dependencies, compiles a standalone executable and runs its
integration tests. Supply a directory as the first argument to override the output location. Keep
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
sources. It checks timestamps for imported Dart files outside the selection, excluding the SDK. It
compares their contents after a metadata change and on timestamp ties. For at least 1,024 existing
external paths it splits metadata checks across three isolates. Only paths cross isolate boundaries.
Each context receives the changed paths so the worker can revisit affected libraries and their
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
entries fall back to analysis. When a writable cache opens, it removes abandoned temporary files
after five minutes. A file lock protects concurrent writes. These limits do not cap the Dart heap.

When a full incremental-mode reply leaves the worker above 384 MiB of resident memory, the worker
waits for the analyzer scheduler to finish and clears linked models before sending the reply. This
threshold triggers cleanup once per full reply. It does not limit peak memory during linking. The
next edit may need to reload libraries from summaries.

After five seconds without requests, the worker clears linked models and prepares the library from
the last edit. A part uses its owning library. Before any edits the worker uses the first resolved
library. This preserves file dependencies for invalidation. The worker serializes preparation with
requests, context expiry and shutdown. The optional `Dart_NotifyDestroyed` embedder call tells the
VM that the working set shrank. Without that export the VM uses its normal garbage collection
schedule. Shorter whole-context timeouts take precedence.

## Prepare Flutter libraries

Run the compiled worker once for a trusted Flutter dependency set. Use its configured package root
and matching Dart SDK. The worker reads the existing package map and resolves synthetic Material and
Cupertino imports. It includes available UI, localization, web plugin, vector math and Flutter Test
packages. It does not run Pub or index the application. The command reports the number of stored
summaries.

```sh
export DART_SDK="$FLUTTER_ROOT/bin/cache/dart-sdk"
target/release/codegraph-native-dart --prepare-sdk /path/to/flutter-project
```

The command creates a private directory at `$HOME/.cache/codegraph/dart-sdk`. Set
`CODEGRAPH_DART_SDK_CACHE` to a canonical absolute path to override it for both preparation and
watch. Existing directories must be private. The prepared store has a separate 96 MiB budget. A
watcher checks its own project store first, then reads compatible prepared summaries. Only the
explicit command writes to the prepared store. Run it again after replacing the worker or upgrading
the SDK. Missing entries use normal analysis.

The store, driver and scheduler use implementation classes from the pinned analyzer package. Verify
those imports, the VM export and the memory tests on upgrades.
