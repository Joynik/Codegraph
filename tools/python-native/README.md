# Experimental Python Native

Build from the repository root with a local Ruff checkout containing the revision pinned in
`prepare.sh`. The script exports an unmodified Git tree into the ignored `tools/ty-upstream`
directory. It refuses to replace an existing export. Keep the worker and host binaries together.

```sh
bash tools/python-native/prepare.sh /path/to/ruff
export CARGO_TARGET_DIR="$PWD/target/python-experiment"
cargo build --locked --release --manifest-path tools/python-native/Cargo.toml
cargo build --locked --release --features python-native --bin codegraph
cargo test --locked --release --manifest-path tools/python-native/Cargo.toml
```

Use a separate settings file for the experiment.

```toml
[python]
mode = "native"
```

```sh
"$CARGO_TARGET_DIR/release/codegraph" index --root /path/to/project --config /path/to/settings.toml
```

The host sends selected Python paths to the worker over standard input. One ty project database
resolves imports, document symbols and outgoing calls. The worker emits resolved calls between
project functions and methods using one-based Unicode coordinates. Codegraph validates the result
and stores a separate snapshot. The default build does not enable this driver.

No installed ty server is needed. The project environment still affects import resolution. The
prototype assumes a single Python project root. A second pass uses the same parsed files and ty
bindings to recover calls through cached functions, nested classes, inherited methods and factory
results. A call site may have multiple conditional destinations, for example when a loop selects
functions from a tuple. Overrides, captured variables and injected defaults can make an existing
target conditional. The worker records functions passed as arguments as callback candidates. A
candidate does not prove execution. The worker skips unresolved calls without project targets and
does not implement full Syntax metadata. Check for a fallback warning when the worker is missing or
fails.

To upgrade, review the pinned Ruff revision, prepare a fresh export and regenerate the worker
lockfile. Compare definition positions, call targets, partial files and process-tree memory before
adopting the revision. The upstream crates are internal to Ruff and can change together.
