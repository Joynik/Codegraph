# Codegraph user guide

Start with [installation](../README.md#install). Run commands from the root of a trusted project.

| Task | Guide |
| --- | --- |
| Browse every command and parameter | [Command reference](commands.md) |
| Select a language server or override its path | [Language servers](servers.md) |
| Find definitions, references and call chains | [Queries](queries.md) |
| Limit output and read partial results | [Source context and output budget](queries.md#source-context-and-output-budget) |
| Understand the index and follow calls across languages | [Index and call graph](graph.md) |
| Trace a Tauri command to its frontend | [Tauri command graph](graph.md#tauri-command-graph) |
| Keep a server ready or configure an agent hook | [Reusable sessions](sessions.md) |
| Give an agent a short search workflow | [Agent guide](../AGENT-GUIDE.md) |

## Build and test from source

Use `mise run build-release` to build the standalone `codegraph` binary. Run `mise run verify` to
check the project. The tests use Python 3 to simulate a language server. See
[release automation](release.md).
