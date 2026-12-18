# Language servers

Defaults are embedded from [servers.toml](../servers.toml). Override individual keys in
`~/.config/codegraph/servers.toml` or use `--config PATH`. Commands are argument arrays. Set
`prefer_project_tsc = false` to force the configured TypeScript command. Use only trusted
configurations and repositories. The CLI runs installed tools and can execute the local TypeScript
binary. Servers can write caches or run build tools. Rust build scripts and procedural macros are
disabled in initialization options, which can reduce coverage.

For example, to use a specific Python server, add this entry to `~/.config/codegraph/servers.toml`.
Replace the example path with the path to your executable.

```toml
python = ["/path/to/ty", "server"]
```

## JavaScript and TypeScript

Codegraph checks for a local `node_modules/.bin/tsc` and TypeScript 7 or later. When both are
present it starts the native server. Otherwise it launches `typescript-language-server`, which needs
a compatible `tsserver.js`. The Homebrew formula links to Homebrew's TypeScript. If that
installation lacks `tsserver.js`, use the npm option in the
[dependency table](../README.md#dependencies). Check which executable your shell finds with
`command -v typescript-language-server`. Set its absolute path in the configuration if needed. Keep
`--stdio` as the second argument.

To keep an existing Homebrew installation, install the npm pair in a separate directory.

```sh
npm install -g --prefix "$HOME/.local/codegraph" typescript-language-server typescript@6
```

Set the executable in `~/.config/codegraph/servers.toml`. Replace `/Users/me` with your home path.

```toml
typescript = ["/Users/me/.local/codegraph/bin/typescript-language-server", "--stdio"]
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
| typescript-language-server | [npm instructions](https://github.com/typescript-language-server/typescript-language-server#installing) | [typescript-language-server](https://formulae.brew.sh/formula/typescript-language-server) |
| SourceKit-LSP | [Swift toolchains](https://www.swift.org/install/macos/) | [Swiftly](https://formulae.brew.sh/formula/swiftly) |
