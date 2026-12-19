# Codegraph

Codegraph helps you and your AI agent see what a code change could affect. Run it in a terminal to
find where a function is defined, who calls it and which parts of the app depend on it. Results
point to files and lines in your local project.

Codegraph supports Rust, Python, TypeScript, JavaScript and
[Dart for Flutter](docs/servers.md#dart-and-flutter) on Apple Silicon Macs. In Tauri apps, it can
trace a Rust command back to the React components that use it. Swift support is experimental. Use
`relations dom-target` and `relations dom-style` to trace scripts through HTML to CSS. See
[HTML and CSS servers](docs/servers.md#html-and-css).

## Install

Install on an Apple Silicon Mac with Homebrew.

```sh
brew install joynik/tap/codegraph
```

To install from source, install [Rust and Cargo](https://rustup.rs/) and run the following commands
from the Codegraph source directory.

```sh
cargo install --path . --locked
codegraph --help
```

Homebrew and Cargo install both `codegraph` and `cg`. If another tool uses `cg`, install from source
with `cargo install --path . --locked --bin codegraph`.

## Dependencies

The default `syntax` mode uses built-in parsers. Language servers are optional. For
[indexed or dynamic analysis](docs/servers.md#analysis-modes), choose one server per language. Set
both `enabled = true` and `command` in its `-lsp` section.

| Language | Recommended setup | Homebrew alternative |
| --- | --- | --- |
| Rust | `rustup component add rust-analyzer` | `brew install rust-analyzer` |
| Python | `uv tool install ty@latest` | `brew install ty` |
| JavaScript / TypeScript | `npm install -g typescript@7` | `brew install typescript` |
| Swift | Install [Xcode](https://developer.apple.com/xcode/) and check `xcrun --find sourcekit-lsp` | `brew install swiftly && swiftly init` |

Cargo installs Codegraph. Rustup installs the Rust language server. For Swift, both Xcode and the
Swift toolchain installed by Swiftly include SourceKit-LSP.

For JavaScript and TypeScript, Codegraph uses Microsoft's built-in language server. Install
TypeScript 7 or later on your PATH even if your project uses an older compiler. To use a project
installation instead, [trust its workspace](docs/servers.md#javascript-and-typescript).

## Get started

Run these commands in a trusted project. Replace `exampleFunction` with a function in your code.

```sh
codegraph init
codegraph def exampleFunction
codegraph callers exampleFunction --depth 1
cg impact exampleFunction --effects
```

`init` creates the index, starts a watcher and writes commented settings. Use `def` to find the
function and `callers` to see direct calls. The last command traces affected callers and tests and
highlights possible changes to files, state or external systems.

Run `codegraph start` in a terminal to keep the graph current until you close that terminal. Idle
language servers can stop and restart on edits. Use `codegraph index` for a one-time refresh. Editor
plugins can run [`codegraph start --foreground --events`](docs/commands.md#editor-events). Check the
session with `codegraph status`. Use `codegraph stop` to disconnect or `codegraph stop --all` to
stop the project. For static analysis without running project tools, use
`codegraph impact exampleFunction --safe`.

## For agents

`cg` groups text results for impact, callers, callees and refs with an estimated 2,000-token budget.
New global settings enable `agent = true` under `[global]` in `~/.config/codegraph/config.toml` to
include source excerpts in call trees. Set `agent = false` under `[global]` in
`.codegraph/config.toml` to opt out per project. You can also
[exclude old code](docs/servers.md#project-exclusions) or enable a
[local journal](docs/servers.md#query-journal).

By default, `init` installs the [agent skill](skills/codegraph/SKILL.md) in
`.agents/skills/codegraph/`. Use `init --no-skill` to skip installation. Codegraph preserves Skills
Manager links. Keep `codegraph` on PATH.

Run `codegraph` for the menu, `codegraph -h` for help or `codegraph -V` for the version. See the
[command reference](docs/commands.md) and [user guide](docs/README.md).

## License

[Apache License 2.0](LICENSE)
