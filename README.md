# Codegraph

**See what a change could break before you edit.** Codegraph builds a local graph of your project on
Apple Silicon Macs. Follow a call back to its callers, find affected tests and jump to the exact
files and lines from your terminal or AI agent.

**Rust** · **Python** · **TypeScript** · **JavaScript** · **Dart** · **Swift** (experimental) ·
**HTML** · **CSS**

[Install](#install) · [Quick start](#get-started) · [Languages](#languages) ·
[Agent setup](#for-agents) · [Commands](docs/commands.md) ·
[Releases](https://github.com/Joynik/Codegraph/releases)

![A React handler calls Rust through Tauri. A JavaScript query connects an HTML button to a CSS rule.](docs/codegraph.svg)

Try `cg ipc` in a Tauri app to find the frontend calls behind registered Rust commands. On a web
page, pair `cg relations dom-target` with `cg relations dom-style` to see which elements a script
selects and which CSS rules could style them.

## Install

Install on an Apple Silicon Mac with Homebrew.

```sh
brew install joynik/tap/codegraph
```

### Install from source

Install [Rust and Cargo](https://rustup.rs/), then run these commands from the Codegraph source
directory.

```sh
cargo install --path . --locked
codegraph --help
```

Homebrew and Cargo install both `codegraph` and `cg`. If another tool uses `cg`, install from source
with `cargo install --path . --locked --bin codegraph`.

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

For a one-time check without creating an index on disk, run `cg impact exampleFunction --safe`.

## Languages

| Language | What you can trace |
| --- | --- |
| [Rust](docs/graph.md#tauri-command-graph) | Calls across modules, methods on typed receivers and registered Tauri commands |
| Python | Imports, re-exports, inherited methods and calls on local instances |
| [TypeScript and JavaScript](docs/servers.md#javascript-and-typescript) | React components, callbacks, imports and DOM queries |
| [Dart and Flutter](docs/servers.md#dart-and-flutter) | Widget callbacks, method chains, generated parts and Riverpod providers |
| [Swift](docs/servers.md#swift) · Experimental | Overloaded functions, closures and calls across targets |
| [HTML and CSS](docs/servers.md#html-and-css) | Stylesheets, selectors, custom properties and markup inserted through `innerHTML` |

## Choose how to analyze your project

Start with the built-in Tree-sitter parsers. You can
[choose a different mode](docs/servers.md#analysis-modes) for each language.

| Mode | When to use it |
| --- | --- |
| `syntax` · Default | Explore a project immediately, with no language server setup. |
| `indexed` | Use saved language server results. Refresh them with `codegraph index` or the watcher. |
| `dynamic` | Let queries ask a language server for additional evidence and save supported results. |

### Keep the graph current

Run `codegraph watch` (alias for `codegraph start`) to keep the graph current until the terminal
closes. Idle language servers can stop and restart on edits. Use `codegraph index` for a one-time
refresh. Editor plugins can run
[`codegraph start --foreground --events`](docs/commands.md#editor-events). Check the session with
`codegraph status`. Use `codegraph stop` to disconnect or `codegraph stop --all` to stop the
project.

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
[command reference](docs/commands.md) and [user guide](docs/README.md). See the
[module map](docs/modules.md) for development.

## Dependencies

The default `syntax` mode uses built-in parsers. Language servers are optional. For
[indexed or dynamic analysis](docs/servers.md#analysis-modes), choose one server per language. Set
both `enabled = true` and `command` in its `-lsp` section.

| Language | Recommended setup | Homebrew alternative |
| --- | --- | --- |
| Rust | `rustup component add rust-analyzer` | `brew install rust-analyzer` |
| Python | `uv tool install ty@latest` | `brew install ty` |
| JavaScript / TypeScript | `npm install -g typescript@7` | `brew install typescript` |
| [Dart](docs/servers.md#dart-and-flutter) | Use the Dart SDK included with Flutter or a standalone Dart SDK | — |
| [HTML and CSS](docs/servers.md#html-and-css) | Use the servers bundled with Visual Studio Code and install Node.js | — |
| Swift | Install [Xcode](https://developer.apple.com/xcode/) and check `xcrun --find sourcekit-lsp` | `brew install swiftly && swiftly init` |

Cargo installs Codegraph. Rustup installs the Rust language server. For Swift, both Xcode and the
Swift toolchain installed by Swiftly include SourceKit-LSP.

For JavaScript and TypeScript, Codegraph uses Microsoft's built-in language server. Install
TypeScript 7 or later on your PATH even if your project uses an older compiler. To use a project
installation instead, [trust its workspace](docs/servers.md#javascript-and-typescript).

## License

[Apache License 2.0](LICENSE)
