# Language servers

[Initialization](commands.md#init) writes defaults to `~/.config/codegraph/servers.toml` and a local
override template to `.codegraph/servers.toml`. It preserves existing files. Codegraph loads
[embedded defaults](../servers.toml), then global settings, then local keys from the query root.
Keep the project directory `.codegraph/` private (0700) and its settings file private (0600). Use
`--config PATH` to apply one file directly over embedded defaults. Commands are argument arrays. Set
`prefer_project_tsc = false` to skip project-local TypeScript discovery. Use only trusted
configurations and repositories. The CLI runs installed tools and can execute the local TypeScript
binary. Servers can write caches or run build tools. Rust build scripts and procedural macros are
disabled in initialization options, which can reduce coverage.

For example, to use a specific Python server, add this entry to `~/.config/codegraph/servers.toml`.
Replace the example path with the path to your executable.

```toml
python = ["/path/to/ty", "server"]
```

## JavaScript and TypeScript

Codegraph uses Microsoft's native server for both languages. It first checks the workspace's
`node_modules/.bin/tsc` and the TypeScript package version. If the executable is missing or the
package is older than version 7, Codegraph checks `tsc --version` on `PATH` with a one-second
timeout. Both routes launch `tsc --lsp --stdio`.

If neither installation qualifies, queries that need the server report an installation error. See
[dependencies](../README.md#dependencies). You can install TypeScript 7 globally while keeping the
project's existing compiler. Remove any obsolete `typescript` override from the settings to restore
automatic discovery.

A custom `typescript` command replaces the PATH check. To force a particular native compiler, set
both keys in your configuration file.

```toml
prefer_project_tsc = false
typescript = ["/opt/homebrew/bin/tsc", "--lsp", "--stdio"]
```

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

Logging is disabled by default. Add this section at the end of the global
`~/.config/codegraph/servers.toml` file. The directory entry is optional.

```toml
[logging]
enabled = true
directory = "~/.config/codegraph/logs"
```

Use an absolute directory or a path starting with `~/`. Set `enabled = false` to stop logging.
Workers read this section on each error. Project overrides and explicit server files cannot
configure logging. For isolated tests, use a temporary HOME and a dedicated directory.

Each line of `errors.jsonl` contains a Unix timestamp in milliseconds, PID, CLI version, stage and
error category. Raw messages, arguments, environment, source and paths are excluded. A process can
report a failure at more than one stage. Invalid CLI syntax is handled before logging. Files use
mode 0600. At 1 MiB, the previous file becomes `errors.1.jsonl`. Logging is best effort. Invalid
settings, a busy writer or unsafe permissions can drop an event. The CLI keeps its normal output and
exit status.

## Diagnosing a slow query

Use `--timings` for group startup and query durations. When error logging is enabled, a failed RPC
adds an `lsp_request` event with the language, fixed method name, request ID, indexing flag, elapsed
milliseconds, effective request limit and remaining overall time. A failed readiness wait uses
`workspaceReady`. A timeout with time left points to the individual request limit. Zero remaining
time indicates that the overall deadline expired. Request IDs are local to one server process. A
related `lsp_query` event describes the failed high-level operation.
