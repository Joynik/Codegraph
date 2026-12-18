# Codegraph

Codegraph helps you and your AI agent see what a code change could affect. Run it in a terminal to
find where a function is defined, who calls it and which parts of the app depend on it. Results
point to files and lines in your local project.

Codegraph supports Rust, Python, TypeScript and JavaScript on Apple Silicon Macs. In Tauri apps, it
can trace a Rust command back to the React components that use it. Swift support is experimental.

## Install

After the first release, install on an Apple Silicon Mac with Homebrew.

```sh
brew install joynik/tap/codegraph
```

To install from source, install [Rust and Cargo](https://rustup.rs/) and run the following commands
from the Codegraph source directory.

```sh
cargo install --path . --locked
codegraph --help
```

One executable includes the indexer. Run `codegraph` for a short menu, `codegraph -h` for help or
`codegraph -V`, `codegraph -v`, `codegraph --version` for the version. See the
[complete command reference](docs/commands.md).

### Short commands for agents

```sh
cg init
cg impact ExampleClass.exampleMethod --agent
cg refs exampleFunction
```

The next release includes `cg` alongside `codegraph`. For text queries, `cg impact`, `cg callers`,
`cg callees` and `cg refs` group results and aim for at most 2,000 tokens. Use `--max-tokens` to
change the limit. Use `codegraph` for the standard output. If another tool owns `cg`, install from
source with `cargo install --path . --locked --bin codegraph`.

## Dependencies

Choose one option per language you use. Skip servers you already have.

| Language | Recommended setup | Homebrew alternative |
| --- | --- | --- |
| Rust | `rustup component add rust-analyzer` | `brew install rust-analyzer` |
| Python | `uv tool install ty@latest` | `brew install ty` |
| JavaScript / TypeScript | `npm install -g typescript@7` | `brew install typescript` |
| Swift | Install [Xcode](https://developer.apple.com/xcode/) and check `xcrun --find sourcekit-lsp` | `brew install swiftly && swiftly init` |

Cargo installs Codegraph. Rustup installs the Rust language server. For Swift, both Xcode and the
Swift toolchain installed by Swiftly include SourceKit-LSP.

For JavaScript and TypeScript, Codegraph uses the language server built into Microsoft TypeScript 7
or later. It checks your project first, then your terminal. If your project uses an older version,
install TypeScript 7 globally without changing the project. Run `tsc --version` to check the
terminal version.

## Set up your project

Run `codegraph init` to create commented settings in `~/.config/codegraph/config.toml` and
`.codegraph/config.toml`. Uncomment `agent = true` for compact source evidence. You can also
[exclude old code](docs/servers.md#project-exclusions) or enable a
[local query journal](docs/servers.md#query-journal).

## Try it

Open a trusted project and replace `exampleFunction` with a function in your code.

```sh
codegraph def exampleFunction
codegraph callers exampleFunction --depth 1
codegraph impact exampleFunction
```

The first command finds the function. The second shows direct calls. The third follows callers
further so you can decide which files to review and which tests to run.

Run `codegraph init` once to keep the index and local settings in `.codegraph/`. This also starts
the language servers. On later visits, use `codegraph start` to warm them again. For a one-time
update run `codegraph index`. Check coverage with `codegraph index --status`. Use
`codegraph index --syntax-only` to skip servers. A current semantic index answers local Rust and
JS/TS function queries after the servers exit. See [settings](docs/servers.md) and
[sessions](docs/sessions.md).

See the [user guide](docs/README.md) for more examples. To give your agent the
[Codegraph skill](skills/codegraph/SKILL.md), import the local folder `skills/codegraph` in Skills
Manager. The agent needs `codegraph` on its PATH.

## License

[Apache License 2.0](LICENSE)
