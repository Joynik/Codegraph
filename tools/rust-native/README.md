# Rust Native

Native resolves Rust calls with rust-analyzer libraries in the worker process. It needs Cargo, a
compatible Rust toolchain with rust-src and the project dependencies. It does not require a
rust-analyzer executable or a running language server. Use trusted projects. This profile disables
build script collection and the procedural macro server. It examines literal arguments in macros.
Missing Cargo metadata can limit coverage. Check stderr before interpreting results.

## Source ownership

| Local branch under `module/rust/native/` | Contents |
| --- | --- |
| `original` | Exact contents of the three published ra_ap archives under upstream/ |
| `mod` | The same tree plus the bounded navigation cache changes |
| `adapter` | This worker, pinned checksums, patch series, reader and tests |

The adapter starts from the application branch. Keep the two vendor trees out of it. The adapter
package, upstream release and local patch revision have separate versions. The mod suffix lives in
upstream.json so Cargo can still resolve the original versions.

## Build and run

Run these commands here with Python 3.12 or newer and cached crates. Use the staging command with
--fetch to populate an empty cache.

```sh
python3 upstream.py verify
cargo build --offline --locked --release
cargo test --offline --locked --release
python3 -m unittest discover
```

Verify checks both committed branch trees against the archives and the applied series. Use prepare
instead of verify in a checkout without the two source branches. Both commands keep a divergent
local upstream/ intact and report the mismatch.

```sh
./native.sh "$PROJECT" > calls.jsonl
python3 reader.py "$SNAPSHOT" index "$PROJECT"
python3 reader.py "$SNAPSHOT" callers src/lib.rs 2 17
codegraph index --root "$PROJECT" --rust-native "$PWD/target/release/codegraph-native"
```

PROJECT is an absolute Cargo project path. SNAPSHOT must be a new directory. Pass any nested Cargo
workspaces after the root for standalone analysis. The shell launcher sets the compact allocator
profile and disables Cargo network access. It uses CARGO_TARGET_DIR if set. The stream records file
IDs local to each workspace, one-based Unicode coordinates, function definitions and all sites
including misses. The SQLite reader serves a fixed snapshot. It does not validate later source
changes.

The existing Codegraph host uses --prepared internally. It accepts only requested sites and known
destinations. This compatibility path still uses the host graph. Standalone analysis discovers sites
independently. Neither path changes dynamic mode.

## Update procedure

A new Rust toolchain triggers a compatibility check. Rust and ra_ap have separate release schedules.
Review the selected 0.x release and its source before adoption.

```text
verified archives -> original -> numbered patches -> mod -> adapter verification
```

1. Test the existing pins with the proposed Rust toolchain and matching rust-src.
2. Stage an approved exact ra_ap release in a new directory outside this checkout. Omit --fetch for
   an offline replay of cached dependencies.
3. Review the dependency lock, recorded source commit, checksums and patch applicability. The
   staging tool builds and tests both workers. A conflict stops staging.
4. Run both binaries on the same immutable inputs. Compare against the last accepted graph as well.
   Measure elapsed time, peak memory and snapshot queries separately.

```sh
python3 upstream.py stage 0.0.373 "$STAGE" --fetch
"$STAGE/codegraph-native-original" "$PROJECT" > "$STAGE/original.jsonl"
"$STAGE/codegraph-native-mod" "$PROJECT" > "$STAGE/mod.jsonl"
python3 compare.py "$STAGE/original.jsonl" "$STAGE/mod.jsonl"
```

5. After review, replace only the tracked upstream/ tree on original with STAGE/original. Include
   deleted files. Commit there, merge original into mod and reconcile the result with
   STAGE/tools/rust-native/upstream. Keep patch changes on mod.
6. On adapter, bring over the reviewed Cargo files and upstream.json. Regenerate the numbered
   patches from original to mod when necessary. Move the old generated upstream/ aside and run
   verify again. Commit only the adapter files.

Staging never moves a ref or publishes a release. Keep the previous three commit IDs and binary
until verification passes. To roll back, build the previous adapter pins in a clean checkout with
prepare. Do not rewrite shared history.

Patch 001 bounds body retention and gives top-level navigation its own evictable inference results.
Recursive inference must keep the upstream cycle-aware query. Remove the patch when upstream offers
equivalent controls and the same site-level and memory tests pass without it.

For the complete graph protocol use the [shared comparison](../native/README.md). This records
changes to conditional calls as well as time and peak worker RSS.

```sh
python3 tools/native/compare.py "$STAGE/codegraph-native-original" "$STAGE/codegraph-native-mod" "$PROJECT"
```
