# Language servers

[Initialization](commands.md#init) writes a settings template to `~/.config/codegraph/config.toml`
and a local override template to `.codegraph/config.toml`. Keep section headers active. Uncomment
only the settings you need. Codegraph loads built-in defaults, then global settings, then local keys
from the query root. Keep the project directory `.codegraph/` private (0700) and its settings file
private (0600). Use `--config PATH` to apply one file directly over embedded defaults. Commands are
argument arrays. Set `prefer_project_tsc = false` to skip project-local TypeScript discovery. Use
only trusted configurations and repositories. The CLI runs installed tools and can execute the local
TypeScript binary. Servers can write caches or run build tools. Rust build scripts and procedural
macros are disabled in initialization options, which can reduce coverage.

Set `hook_timeout_minutes` under `[session]` in either file. A local value overrides the global
value. The default is 30 minutes. See [hook behavior](sessions.md#optional-hook).

For example, to use a specific Python server, add this entry to `~/.config/codegraph/config.toml`.
Replace the example path with the path to your executable.

```toml
python = ["/path/to/ty", "server"]
```

New [global settings](../config.toml) enable `agent = true` for impact, callers and callees. Local
files inherit this setting. To disable it for one project, set `agent = false` above all sections in
`.codegraph/config.toml`. Existing settings keep their previous behavior. Without a setting, agent
mode is off. Explicit `--agent`, `--no-agent`, `--json` or `--context` takes precedence. Safe mode
skips user settings.

Codegraph discovers only `config.toml`. Run `codegraph init --index-only` to create missing settings
files. Existing `servers.toml` files are ignored and left untouched.

## Project exclusions

Codegraph skips `node_modules/`, `target/`, `__pycache__/`, `venv/` and directories containing
`pyvenv.cfg`. Hidden directories include `.venv/` and caches such as `.mypy_cache/`, `.ruff_cache/`
and `.pytest_cache/`. A normal `env/` directory stays visible.

Add rules under `[exclude]` in `~/.config/codegraph/config.toml` for all projects. Use
`.codegraph/config.toml` for additional project rules. For example, set `paths = ["generated/"]`
globally and add these project rules. Both lists apply.

```toml
[exclude]
paths = ["/legacy/", "/src/old.rs", "*.generated.ts"]
```

A leading slash anchors a rule to the project root. A trailing slash selects a directory and all its
contents. Use `legacy/` to match directories with that name at any depth. Use `old.rs` for a file
name at any depth. Patterns use gitignore syntax with forward slashes. Use `paths = []` to clear
only the additions in that file. Negation and parent traversal are unsupported.

Run `codegraph index` to refresh immediately. Watch mode detects both files. It checks global
settings every two seconds. These rules apply to discovery, graph construction and live query
results, including explicit positions. Language servers can still read dependencies independently.
Safe mode ignores both settings files but retains built-in filters. Use the normal CLI for a
filtered project.

The optional local `[index]` section accepts `respect_gitignore = true` and
`include = ["/build/keep.rs"]`. These keys override the corresponding legacy `.codegraph/index.toml`
keys. Global and project exclusions always take precedence over includes. The discovery rules still
apply when `--config` selects a separate server file.

## JavaScript and TypeScript

By default Codegraph looks for Microsoft TypeScript 7+ on PATH. Check with `tsc --version`. Older
projects can keep their compiler. The server runs with `tsc --lsp --stdio`.

To try `node_modules/.bin/tsc` first, add the exact workspace root to the global configuration or an
explicit `--config` file. A project cannot grant itself trust.

```toml
trusted_projects = ["/absolute/path/to/workspace"]
```

Set `prefer_project_tsc = false` to skip this lookup. An explicit `typescript` command overrides
both discovery paths. Remove old `typescript-language-server` overrides.

## Swift

Swift support is experimental. After `swiftly init`, follow the shell setup instructions printed by
Swiftly. Check `command -v sourcekit-lsp` in a new terminal. References can be incomplete when the
Swift project lacks a build index.

## Name lookup

Name lookup scans matching source files and requests document symbols. It skips hidden paths,
symlinks and common dependency or build directories. For ambiguous names, unsupported document
symbols or large projects, use a file position. No persistent Codegraph index, background service or
project setup is required.

## Installation references

| Server | Upstream | Homebrew |
| --- | --- | --- |
| rust-analyzer | [Rustup](https://rust-analyzer.github.io/book/rust_analyzer_binary.html) | [rust-analyzer](https://formulae.brew.sh/formula/rust-analyzer) |
| ty | [Astral](https://docs.astral.sh/ty/installation/) | [ty](https://formulae.brew.sh/formula/ty) |
| Microsoft TypeScript | [TypeScript](https://github.com/microsoft/TypeScript) | [typescript](https://formulae.brew.sh/formula/typescript) |
| SourceKit-LSP | [Swift toolchains](https://www.swift.org/install/macos/) | [Swiftly](https://formulae.brew.sh/formula/swiftly) |

## Error logs

Group related failures by `operation_id`. For server errors, check the numeric RPC code and attempt.
Read requests retry content changes (-32801) and server cancellations (-32802) up to twice within
the original deadline.

Enable errors in the global or private project configuration. Set the local value to false to
override a global opt-in. Each project writes only to its own `.codegraph/logs/`. Directories use
mode 0700. Codegraph checks the settings again when handling an error.

```toml
[logging]
enabled = true
```

Each line of `errors.jsonl` contains a Unix timestamp in milliseconds, PID, CLI version, stage and
error category. Raw messages, arguments, environment, source and paths are excluded. A process can
report a failure at more than one stage. Invalid CLI syntax is handled before logging. Files use
mode 0600. At 1 MiB, the previous file becomes `errors.1.jsonl`. Logging is best effort. Invalid
settings, a busy writer or unsafe permissions can drop an event. The CLI keeps its normal output and
exit status.

## Query journal

Enable the journal locally in `.codegraph/config.toml` or set global defaults.

```toml
[journal]
enabled = true
include_responses = false
retention_days = 7
```

Each query writes one JSON line under `.codegraph/journal/`. Files use the UTC day number since the
Unix epoch. Set `retention_days` to a positive integer including today. The default is seven. The
next enabled query deletes earlier daily files. Each day has an 8 MiB limit. A busy or unsafe
destination can drop events. Setup commands and CLI parsing failures are excluded.

`--safe` skips the journal by default. For a diagnostic session, set
`export CODEGRAPH_JOURNAL_SAFE=1` and enable `[journal]` with `enabled = true` in the private
project config. Use `unset CODEGRAPH_JOURNAL_SAFE` to stop capture. Safe entries report
`safe: true`, `index: "memory"`, timing and outcome. They omit targets and responses even
with response capture enabled. Analysis still ignores the saved graph and LSP.

Regular entries contain target names, query options, elapsed microseconds, output bytes and exit code. Graph
queries also report index availability and routing timings. When CODEGRAPH_SESSION is set, its hash
helps correlate requests. Counts include human and automated CLI calls. The assessment describes the
query only. An answered query returned evidence, partial means coverage was limited, empty means no
matches, and failed means no usable result after an error. Check `reason` for details. `test_sites`
counts test locations summarized separately from `result_rows`. A positive count contributes to the
assessment even when all callers are tests. `depth_limit_reached` records whether a graph edge
reached the requested depth. This alone does not make the response partial or prove that more edges
exist beyond that depth. `task_success` stays null because the CLI cannot observe the final task.

Enable `include_responses` only when needed. It stores the rendered query report up to 256 KiB.
Larger reports get an omission flag. Symbol names alone can be confidential. Review the journal
before sharing it. Disabling capture does not erase existing files.

## Diagnosing a slow query

Use `--timings` for group startup and query durations. When error logging is enabled, a failed RPC
adds an `lsp_request` event with the language, fixed method name, request ID, indexing flag, elapsed
milliseconds, effective request limit and remaining overall time. A failed readiness wait uses
`workspaceReady`. A timeout with time left points to the individual request limit. Zero remaining
time indicates that the overall deadline expired. Request IDs are local to one server process. A
related `lsp_query` event describes the failed high-level operation.
