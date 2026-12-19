# Benchmarks

Measure CLI latency, compare resolved calls and check memory use during repeated edits. Run the
examples from this directory with Python 3.10+, Git, tar and a Codegraph executable. The memory
samplers use macOS `ps`. Use trusted repositories and tools.

## Local workspace

Only this README, the ignore rules and top-level Python scripts belong in Git. Keep inputs, prompts,
scoring guides and pinned revisions under `projects/<name>/`. Store raw logs and exports under
`results/<run>/`. Both directories stay local.

```sh
mkdir -p projects results
BIN="$(command -v codegraph)"
REPO=/absolute/path/to/checkout
REV="$(git -C "$REPO" rev-parse HEAD)"
```

Replace the example paths and symbols below with values from your checkout. The Git runners extract
a committed snapshot into a temporary directory. Uncommitted changes and submodule contents are
excluded. Choose fresh output paths for each run.

## Measure query latency

```sh
python3 measure.py "$BIN" "$REPO" results/query.jsonl my_function --revision "$REV"
```

Pass one or more symbols. Use `--lang` to restrict watcher startup. Each JSON line records a phase,
revision, elapsed milliseconds, exit status and command output. Separate setup, first query,
repeated query and watcher queries. Check timing diagnostics before treating a repeated query as a
cache hit.

## Measure Rust indexing

```sh
python3 rust_layers.py "$BIN" results/fixture syntax indexed --trials 5
python3 rust_layers.py "$BIN" results/run syntax indexed dynamic \
  --project "$REPO" --revision "$REV" --source src/lib.rs --target leaf --caller entry
```

Without project arguments the runner builds a small Rust fixture. With a checkout it appends a
newline to the selected file in the temporary copy. Use a repository-relative Rust path. Install
rust-analyzer for semantic analysis. The `missing` case tests an unavailable server. Check server
starts, enrichment and query exit codes before interpreting results.

Each trial measures initial indexing and reindexing. The first trial also records query output and
exports call sites. Use `--hot` to change repeated query counts and `--ipc` for IPC queries. The
exporter reads the internal cache format and may need updates across versions.

## Compare resolved calls

```sh
python3 compare_sites.py results/run/syntax.sites.jsonl results/run/indexed.sites.jsonl --diff
```

Use identical source snapshots. Each JSONL row contains the caller path, line and column, call line
and column, target path, line and column, and a callback flag. The Rust exporter skips callbacks and
prefers confirmed targets when available. The adjacent `.sites.json` file retains unresolved sites
and both target candidates.

The comparison preserves duplicates. A changed target counts as one removal and one addition.
Inspect differences against source before scoring accuracy. Equal totals can hide changed calls.

## Check sustained memory use

```sh
python3 soak.py "$BIN" --seconds 60 --clients 2 --functions 1000 --watch > results/soak.csv
```

The runner generates Python files, edits a caller and checks each response. Omit `--watch` for a run
without a persistent watcher. Compare RSS per process in KiB during the run and after idle. Sampling
can miss short peaks. RSS growth alone cannot prove a leak.

## Compare builds

1. Pin the source revision, toolchain, machine, settings and query inputs.
2. Alternate build order for at least five paired trials. Keep logs separate.
3. Check errors, partial answers and changed targets before comparing performance.
4. Report median and p95 latency per phase, sample counts and sampled peak RSS.
