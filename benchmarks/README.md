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

## Disposable Linux benchmarks

Run these commands from the repository root. Install Python 3.12+, mise, Cargo, Ruff, Gitleaks and
GitHub CLI. Authenticate with Codespaces access and grant user access for billing summaries. Use
only trusted repositories. Cargo and language servers can execute project code.

Create the ignored file `benchmarks/projects/cloud.json`. Replace the example values with pinned
versions, a public repository and a full Git commit. Configure servers already available on the
Linux machine. Setup installs rust-analyzer and Graphify when needed.

```json
{
  "toolchain": "1.100.1",
  "graphify": "0.9.131",
  "projects": {
    "sample": {
      "repo": "owner/repository",
      "sha": "0000000000000000000000000000000000000000",
      "languages": ["rust"],
      "servers": {"rust": ["rust-analyzer"]},
      "query": ["refs", "src/lib.rs:1:8"],
      "edit": "src/lib.rs"
    }
  }
}
```

Check your remaining allowance and block paid overages in GitHub first. `--free-only` confirms you
did this. It cannot enforce billing settings. The time limit reserves time for downloads. Background
jobs require manual cleanup. GitHub can charge for storage while stopped.

```text
plan → create or resume → cache tools and builds → measure → verify reports → stop and delete
```

```sh
mise run bench:plan -- --module rust-semantics
mise run bench:run -- --free-only --project sample --minutes 45 --finish
```

For a series, reuse the same machine until the final command.

```sh
mise run bench:start -- --free-only
mise run bench:compare -- --baseline HEAD --language rust --modes syntax,indexed --trials 2
mise run bench:run -- --project sample --modes watch,dynamic --background
mise run bench:status
mise run bench:logs
mise run bench:collect
mise run bench:finish
mise run bench:report
```

Use `--changed` with a baseline or select individual module directories with `--module`. The
candidate includes tracked build inputs from the working tree. Stage new inputs first. Use
`--candidate` for a Git revision. The controller checks the bundle for secrets before upload. Each
trial uses a fresh checkout. Modes run serially. The default modes are `syntax,indexed,graphify`.
Optional `native` builds a separate Rust worker. Watch measures an edit. Dynamic repeats a query.

Use `bench:stop` to pause between runs. A new run resumes the machine. If disconnected, check status
before retrying. Run `bench:finish` after the worker exits. It downloads outstanding reports,
verifies checksums and removes only the recorded machine. Find HTML, CSV, JSON, logs and the
deletion receipt under `benchmarks/results/cloud/`. Billing estimates include preparation and
shutdown. Check GitHub for final usage.

Indexed allows 120 seconds per server request and 1,050 seconds per workspace. A timeout triggers
one retry in the same checkout so the server can resume from a checkpoint. Measurements include both
attempts. Partial layers remain visible and do not contribute to coverage scores. These limits apply
only to this benchmark.

Foreground commands hold a local lock until collection completes. Use status or logs to inspect
them. After an interrupted download, finish retries collection before deleting the machine. A
stopped machine retains its disk until deletion or expiry. The default series budget is 45 minutes.
