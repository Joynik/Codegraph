# Codegraph

**See what a change could break before you edit.** Codegraph builds a local graph of your project on
Apple Silicon Macs and Linux. Follow a call back to its callers, find affected tests and jump to the
exact files and lines from your terminal or AI agent.

**Rust** · **Python** · **TypeScript** · **JavaScript** · **Dart** · **Swift** (experimental) ·
**HTML** · **CSS**

[Install](#install) · [Quick start](#get-started) · [Languages](#languages) ·
[Architecture](#how-the-modules-work-together) · [Agent setup](#for-agents) ·
[Commands](docs/commands.md) ·
[Releases](https://github.com/Joynik/Codegraph/releases)

![A React handler calls Rust through Tauri. A JavaScript query connects an HTML button to a CSS rule.](docs/codegraph.svg)

## What you can trace in 0.12.0

| Question | Run |
| --- | --- |
| Which Flutter screens do GoRouter routes open? | `cg relations route --lang dart` |
| Is my configured analyzer working? | `codegraph doctor --check` |
| What changed since a Git revision? | `cg impact --since HEAD~1` |
| Why did a call resolve to this function? | `cg explain src/main.rs:12:5` |
| Why is coverage incomplete? | `cg index --status --why` |
| Which callers and tests could a change affect? | `cg impact exampleFunction --effects` |
| Which frontend call reaches a registered Rust command? | `cg ipc` |
| Which elements does a script select, and which CSS rules match? | `cg relations dom-target dom-style` |
| Which Swift files compile together? Where does the program run? | `cg relations compiles embeds launches` |
| Where do processes exchange data through files, pipes or sockets? | `cg relations interop` |

A call and a shared data format tell you different things. For example, Codegraph can match a Rust
serialization record to a Swift decoder by name and keys. Inspect the source locations in
[relations](docs/commands.md#relations) to verify the handoff. Dynamic file paths remain candidates.

## Install

Install on an Apple Silicon Mac with Homebrew.

```sh
brew install joynik/tap/codegraph
```

On Linux, build from source or choose the `linux-x86_64` or `linux-arm64` archive from
[Releases](https://github.com/Joynik/Codegraph/releases). Download the matching `.sha256` file and
run `sha256sum -c <archive>.sha256` before extracting it. Keep `cg` and the included
`codegraph-native-*` workers alongside `codegraph`.

### Install from source

Install [Rust and Cargo](https://rustup.rs/), then run these commands from the Codegraph source
directory.

```sh
cargo install --path . --locked
codegraph --help
```

Homebrew and Cargo install both `codegraph` and `cg`. If another tool uses `cg`, install from source
with `cargo install --path . --locked --bin codegraph`.

### Build only the analyzers you need

The default build includes seven language providers. JavaScript and TypeScript share one. For a
smaller build with local Rust analysis and optional Python language server support, run

```sh
cargo build --locked -p codegraph --no-default-features --features rust-syntax,python-lsp
```

[Cargo features](docs/modules.md#selective-builds) select which adapters ship in the binary. Project
settings choose which of those adapters run.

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
| [Rust](docs/graph.md#tauri-command-graph) | Calls across Cargo packages, traits, generic receivers, macros and Tauri commands |
| Python | Imports, re-exports, inherited methods and calls on local instances |
| [TypeScript and JavaScript](docs/servers.md#javascript-and-typescript) | React components, callbacks, imports and DOM queries |
| [Dart and Flutter](docs/servers.md#dart-and-flutter) | Widget callbacks, method chains, generated parts and Riverpod providers |
| [Swift](docs/servers.md#swift) · Experimental | Overloads, closures, compilation units and Rust interop |
| [HTML and CSS](docs/servers.md#html-and-css) | Stylesheets, selectors, custom properties and markup inserted through `innerHTML` |

## Choose how to analyze your project

Start with the built-in Tree-sitter parsers. You can
[choose a different mode](docs/servers.md#analysis-modes) for each language.

| Mode | When to use it |
| --- | --- |
| `syntax` · Default | Explore a project immediately, with no language server setup. |
| `native` | Use a saved worker graph. Dart, Rust and Python support this without an LSP server. |
| `indexed` | Use saved language server results. Refresh them with `codegraph index` or the watcher. |
| `dynamic` | Let queries ask a language server for additional evidence and save supported results. |

Language servers are off by default. Set `enabled = true` and `command` in the language’s `-lsp`
section. If the server is unavailable, the local graph remains usable. Run `cg status` to compare
configured and effective modes. With `indexed`, set `dynamic_fallback = true` to allow live queries
when the watcher cannot maintain that language. The default is `false`.

### Dart Native

Set `mode = "native"` in `[dart]` and run `cg index --lang dart`. The
[Dart worker](tools/native/dart/README.md) uses the official Dart analyzer for Dart and Flutter
projects. It needs a Dart SDK and the project's resolved packages. See
[SDK selection and setup](docs/servers.md#dart-and-flutter).

### Python Native

Set `mode = "native"` in `[python]`, then run `cg index` or `cg watch`. The bundled
[Python worker](tools/python-native/README.md) uses ty without a language server. Project
dependencies affect import resolution. For on-demand updates, select `mode = "dynamic"` and set
`backend = "native"` in `[python-dynamic]`. Syntax remains the default.

### Rust Native · optional

Set `mode = "native"` in `[rust]`. Run `cg index` or `cg watch`. The bundled
[worker](tools/rust-native/README.md) uses Cargo, rustc, rust-src and cached dependencies. It exits
after each build. Build scripts and the procedural macro server stay off. Use trusted projects.
Check `cg index --status --json` for partial coverage.

For on-demand updates, set `mode = "dynamic"` and select `backend = "native"` in `[rust-dynamic]`.
An unchanged graph is reused. The default backend remains `"lsp"`. See
[worker setup and cache behavior](docs/modules.md#optional-native-analysis).

The legacy [separate worker](tools/ra-native/README.md) uses rust-analyzer libraries.
**Use only trusted projects and binaries.** Cargo can run build scripts and procedural macros. Pass
the same absolute worker path when indexing and querying.

```sh
cg index --rust-native /absolute/path/to/codegraph-ra
cg callers exampleFunction --rust-native /absolute/path/to/codegraph-ra
```

The saved results also support `callees` and `impact`. Run the index command again after edits. For
this command, `--rust-native` selects `indexed` for Rust and bypasses the Rust language server. The
watcher does not refresh this legacy overlay.

### Keep the graph current

Run `codegraph watch` (alias for `codegraph start`) to keep the graph current until the terminal
closes. Idle language servers can stop and restart on edits. Use `codegraph index` for a one-time
refresh. Editor plugins can run
[`codegraph start --foreground --events`](docs/commands.md#editor-events). Check the session with
`codegraph status`. Use `codegraph stop` to disconnect or `codegraph stop --all` to stop the
project.

Multiple workspaces can share a project graph. Codegraph keeps server results separate by workspace
and language. After an interrupted semantic pass, rerun `cg index` to resume compatible work. For
large workspaces, `cg index --index-timeout 3600` allows one hour per workspace after server
startup. Check coverage with `cg index --status --json`.

## How the modules work together

```mermaid
flowchart TB
    A["CLI or agent"] --> B["Application"]
    W["Watcher"] -->|edits| B
    B -->|index| C["Analysis · parsers and bridges"]
    C --> D["Core · resolve calls"]
    D --> E["Storage · project snapshot"]
    B -.-> N["Native language worker"]
    N -.-> E
    B -.-> F["Optional LSP"]
    F -.-> G["Saved evidence"]
    B -->|request| Q["Query"]
    E --> Q
    G --> Q
    Q --> O["Output · text or JSON"]
    classDef localFlow fill:#dbeafe,stroke:#2563eb,color:#172554
    classDef extra fill:#d1fae5,stroke:#059669,color:#064e3b
    class C,D,E localFlow
    class F,G extra
```

Solid arrows show local analysis and queries. Dotted arrows show optional server or worker results.
Follow an edit or a query in the [module map](docs/modules.md#analysis-pipeline). It also covers
[provider interfaces](docs/modules.md#provider-interfaces) and
[independent package versions](docs/modules.md#development-and-versions).

## For agents

`cg` groups text results for impact, callers, callees, refs and explain with an estimated
2,000-token budget. New global settings enable `agent = true` under `[global]` in
`~/.config/codegraph/config.toml` to include source excerpts in call trees. Set `agent = false`
under `[global]` in `.codegraph/config.toml` to opt out per project. You can also
[exclude old code](docs/servers.md#project-exclusions) or enable a
[local journal](docs/servers.md#query-journal).

By default, `init` installs the [agent skill](skills/codegraph/SKILL.md) in
`.agents/skills/codegraph/`. Use `init --no-skill` to skip installation. Codegraph preserves Skills
Manager links. Keep `codegraph` on PATH.

Run `codegraph` for the menu, `codegraph -h` for help or `codegraph -V` for the version. See the
[command reference](docs/commands.md) and [user guide](docs/README.md).

## Dependencies

For [indexed or dynamic analysis](docs/servers.md#analysis-modes), choose one server per language.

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
