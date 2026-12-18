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

Codegraph selects one server for both languages. With default settings it checks these options in
order.

1. Use the workspace's executable `node_modules/.bin/tsc` if the local TypeScript package is 7+.
2. Check `tsc --version` on `PATH` from the workspace. Use it if it reports 7+ within one second.
3. Use `typescript-language-server --stdio` with a compatible `tsserver.js`, such as TypeScript 6.

The first two options run Microsoft's native server with `--lsp --stdio`. Codegraph selects the
command before startup. If the selected server fails to initialize, the CLI reports the error. A
custom `typescript` command replaces steps 2 and 3. Set `prefer_project_tsc = false` as well to skip
project discovery and always use your command.

To force a particular native compiler, set both keys in your configuration file.

```toml
prefer_project_tsc = false
typescript = ["/opt/homebrew/bin/tsc", "--lsp", "--stdio"]
```

### Legacy server

Use this option for projects that require the older TypeScript service. The Homebrew
`typescript-language-server` formula can pick up a TypeScript 7 installation that lacks
`tsserver.js`.

To keep an existing Homebrew installation, install the npm pair in a separate directory.

```sh
npm install -g --prefix "$HOME/.local/codegraph" typescript-language-server typescript@6
```

Set the executable in `~/.config/codegraph/servers.toml`. Replace `/Users/me` with your home path.

```toml
prefer_project_tsc = false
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
| Microsoft TypeScript | [TypeScript](https://github.com/microsoft/TypeScript) | [typescript](https://formulae.brew.sh/formula/typescript) |
| typescript-language-server | [npm instructions](https://github.com/typescript-language-server/typescript-language-server#installing) | [typescript-language-server](https://formulae.brew.sh/formula/typescript-language-server) |
| SourceKit-LSP | [Swift toolchains](https://www.swift.org/install/macos/) | [Swiftly](https://formulae.brew.sh/formula/swiftly) |
