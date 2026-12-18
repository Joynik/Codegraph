# Codegraph

Codegraph helps you and your AI agent see what a code change could affect. Run it in a terminal to
find where a function is defined, who calls it and which parts of the app depend on it. Results
point to files and lines in your local project.

Codegraph supports Rust, Python, TypeScript and JavaScript on Apple Silicon Macs. In Tauri apps, it
can trace a Rust command back to the React components that use it. Swift support is experimental.

## Install

Install Rust and Cargo. From the Codegraph source directory, run

```sh
cargo install --path . --locked
codegraph --help
```

Cargo installs both Codegraph and its indexer. Keep both commands on your `PATH`.

## Set up your project

Install the language server for the code you want to explore. Use `rust-analyzer` for Rust, `ty` for
Python or `typescript-language-server` with TypeScript for web projects. Codegraph also recognizes a
project's native TypeScript 7 server.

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
