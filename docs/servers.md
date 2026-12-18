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

Rust uses rust-analyzer, Python uses ty, TypeScript 7 uses the local native tsc when present. The
fallback typescript-language-server needs compatible tsserver files. Swift is experimental.
SourceKit-LSP definitions worked outside the sandbox, but references missed a call without an index.

Name lookup scans matching source files and requests document symbols. It skips hidden paths,
symlinks and common dependency or build directories. For ambiguous names, unsupported document
symbols or large projects, use a file position. No persistent Codegraph index, background service or
project setup is required.
