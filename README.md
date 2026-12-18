# Codegraph

Codegraph helps you and your AI agent see what a code change could affect. Run it in a terminal to
find where a function is defined, who calls it and which parts of the app depend on it. Results
point to files and lines in your local project.

Codegraph supports Rust, Python, TypeScript and JavaScript on Apple Silicon Macs. In Tauri apps, it
can trace a Rust command back to the React components that use it. Swift support is experimental.

## Install

Install [Rust and Cargo](https://rustup.rs/). From the Codegraph source directory, run

```sh
cargo install --path . --locked
codegraph --help
```

Cargo installs both Codegraph and its indexer. Keep both commands on your `PATH`.

## Dependencies

Choose one option per language you use. Skip servers you already have.

| Language | Recommended setup | Homebrew alternative |
| --- | --- | --- |
| Rust | `rustup component add rust-analyzer` | `brew install rust-analyzer` |
| Python | `uv tool install ty@latest` | `brew install ty` |
| JavaScript / TypeScript | `npm install -g typescript-language-server typescript@6` | `brew install typescript-language-server` |
| Swift | Install [Xcode](https://developer.apple.com/xcode/) and check `xcrun --find sourcekit-lsp` | `brew install swiftly && swiftly init` |

Cargo installs Codegraph. Rustup installs the Rust language server. For Swift, both Xcode and the
Swift toolchain installed by Swiftly include SourceKit-LSP.

If your project has a local TypeScript 7 installation, Codegraph uses its built-in server. You can
skip the JavaScript row. Otherwise, prefer npm. The Homebrew server can fail with TypeScript 7. See
[server setup](docs/servers.md#javascript-and-typescript).

## Set up your project

Most projects need no configuration. If your server has a different name or location, set its path
in [the server settings](docs/servers.md).

## Try it

Open a trusted project and replace `save_project` with a function in your code.

```sh
codegraph def save_project
codegraph callers save_project --depth 1
codegraph impact save_project
```

The first command finds the function. The second shows direct calls. The third follows callers
further so you can decide which files to review and which tests to run.

The first query can take a few seconds. Codegraph prepares its index automatically.

See the [user guide](docs/README.md) for more examples or the [agent guide](AGENT-GUIDE.md) for a
short instruction you can give your AI assistant.

## License

[Apache License 2.0](LICENSE)
