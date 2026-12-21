# Python Native

Release archives and Homebrew include the worker. To build it from source, run these commands from
the repository root. Replace `--fetch` with a local Ruff checkout for an offline export. The script
exports an unmodified Git tree into the ignored `tools/ty-upstream` directory. It refuses to replace
an existing export. Keep the worker and host binaries together.

```sh
bash tools/python-native/prepare.sh --fetch
export CARGO_TARGET_DIR="$PWD/target"
cargo build --locked --release --manifest-path tools/python-native/Cargo.toml
cargo build --locked --release --bin codegraph
cargo test --locked --release --manifest-path tools/python-native/Cargo.toml
```

Enable the worker in your settings file.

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
and stores a separate snapshot. Syntax remains the default mode.

No installed ty server is needed. The project environment still affects import resolution. The
worker assumes a single Python project root. A second pass uses the same parsed files and ty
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

## Updating ty

The [pin](upstream.rev) selects an exact Ruff commit. Keep the full Cargo workspace for path
dependencies. Compile only the worker and its dependencies. Keep vendor trees out of main.

```text
Ruff commit → original → mod (unchanged) → adapter tests → host tests → release
```

Use the four local branches under `module/python/native/`.

1. On `adapter`, put the approved full commit ID in `upstream.rev`. In a clean checkout, run
   `bash tools/python-native/prepare.sh --fetch`. The script refuses to replace an existing tree.
2. In a separate `original` checkout, replace only `tools/ty-upstream` with the exact Git tree of
   the pinned Ruff commit. Verify the subtree ID matches the upstream tree before committing.
   Fast-forward `mod` to `original` while no patches are needed. Never merge either into main.
3. On `adapter`, run `cargo check --manifest-path tools/python-native/Cargo.toml`. Review lockfile
   changes and adjust the worker for API changes. Repeat the locked builds and tests above.
4. On `host`, verify the default CLI and the isolated `python-native` feature. Compare saved calls,
   conditional destinations, time and peak memory with the previous worker. Integrate only the
   adapter and host changes. Keep the previous pin and lockfile together for rollback.
