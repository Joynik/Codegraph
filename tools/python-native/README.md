# Python Native

Release archives and Homebrew include the worker. To build it from source, run these commands from
the repository root. Replace `--fetch` with `--checkout /path/to/ty` (submodule initialized) for an
offline export. The script exports an unmodified Git tree into the ignored `tools/ty-source`
directory. It refuses to replace an existing export. Keep the worker and host binaries together.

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

Select a numeric tag from [ty](https://github.com/astral-sh/ty). Its official submodule supplies the
Rust libraries. The [manifest](upstream.json) pins the tag, Git commits, source tree ID and SHA-256
digests before and after patches. Keep the vendor branches local.

```text
ty tag → verified submodule → original → optional patches → mod → adapter and host checks
```

1. On `module/python/native/adapter`, choose a new directory outside the checkout. Run
   `python3 tools/python-native/upstream.py stage 1.5.0 "$STAGE" --fetch`. To use a local clone with
   cached dependencies, replace `--fetch` with `--checkout /path/to/ty`.
2. Review the staged `tools/python-native/upstream.json`, Cargo.lock and test results. The script
   builds and tests the pristine worker. If numbered `patches/*.patch` change the sources, it also
   builds and tests the modified worker. With identical trees it copies the binary.
3. [Compare](../native/README.md) `$STAGE/original-worker` and `$STAGE/mod-worker` on identical
   input. Also compare the last accepted worker with the candidate.
4. On `module/python/native/original`, import the exact Git subtree from the pinned submodule at
   `tools/ty-upstream`. On `module/python/native/mod`, carry forward only reviewed patches. Keep
   these branches out of main. On the adapter branch adopt the approved manifest and lockfile.
5. In a clean checkout, run the preparation command above, then
   `python3 tools/python-native/upstream.py verify` with both local branches available. On
   `module/python/native/host`, test default and isolated Python Native builds. Preserve the
   previous manifest and lockfile together for rollback.
