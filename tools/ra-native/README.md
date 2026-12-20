# Native Rust call resolution experiment

This standalone binary uses Codegraph's Syntax index and the rust-analyzer IDE library directly.
Building Codegraph does not compile this tool. It has a separate Cargo.lock and uses no LSP
transport or SCIP file.

Run on a trusted Cargo project. Cargo may execute build scripts and rust-analyzer may load
procedural macros. Install rust-src for the active toolchain.

```sh
cargo run --locked --release --manifest-path tools/ra-native/Cargo.toml -- /path/to/project > calls.jsonl
```

Pass nested workspace directories relative to the project root after the root argument. Each source
belongs to its deepest selected workspace. The tool loads one workspace at a time. It builds or
refreshes the Syntax cache, then releases the full graph before native analysis.

The output is one JSON array per resolved Rust call site. Fields are the call location, destination
declaration, and a boolean indicating a unique native match. A false value means the tool kept the
Syntax target. Locations contain a path relative to the root, a one-based line and a one-based
Unicode character column. Progress and timing go to stderr.

Only direct calls with local function targets are included. Unknown or ambiguous native results
never replace a Syntax target. References outside call expressions, callbacks and cross-language
links are outside this experiment. JSONL is a separate artifact and does not replace the published
semantic layer used by Codegraph queries.

The analyzer uses the default rust-analyzer analysis flags for tests, debug assertions and miri.
These can differ from an application's release build. A successful metadata fallback can leave
dependencies unresolved. Inspect stderr for workspace coverage and Cargo warnings.

## Integrated worker

The default standalone feature includes the Rust indexer for direct CLI runs. For a worker that only
receives prepared requests, build without it.

```sh
cargo build --release --locked --manifest-path tools/ra-native/Cargo.toml --no-default-features
```

This binary requires `--prepared`. The Codegraph host supplies this flag and the input graph.

Build with `cargo build --release --locked --manifest-path tools/ra-native/Cargo.toml`. Use
`codegraph index --rust-native /absolute/path/to/codegraph-ra` only on trusted projects. Pass the
same option to callers, callees or impact to read the saved direct calls. The host supplies Syntax
sites on standard input to the worker in prepared mode. It validates returned coordinates and the
source generation before publishing a separate overlay. Queries never start the worker. Missing,
incompatible or stale results leave Syntax intact. The option does not enable dynamic lookups,
references or watcher refreshes.
