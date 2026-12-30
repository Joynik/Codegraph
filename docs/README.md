# Codegraph 0.12.0 user guide

Start with [installation](../README.md#install). Run commands from the root of a trusted project.

| Task | Guide |
| --- | --- |
| Browse every command and parameter | [Command reference](commands.md) |
| Choose Syntax, Indexed or Dynamic | [Analysis modes](servers.md#analysis-modes) |
| Follow an edit or query through the modules | [Architecture diagram](modules.md#analysis-pipeline) |
| Build a subset of languages | [Cargo features](modules.md#selective-builds) |
| Analyze Dart calls and Flutter routes | [Dart and Flutter](servers.md#dart-and-flutter) |
| Trace Python calls with ty | [Python Native](../tools/python-native/README.md) |
| Verify direct Rust calls with a separate worker | [Rust Native](modules.md#optional-native-analysis) |
| Inspect build inputs, data exchange and native symbols | [Cross-language relations](commands.md#relations) |
| Select a language server or override its path | [Language servers](servers.md) |
| Find definitions, references and call chains | [Queries](queries.md) |
| Limit output and read partial results | [Source context and output budget](queries.md#source-context-and-output-budget) |
| Understand the index and follow calls across languages | [Index and call graph](graph.md) |
| Trace a Tauri command to its frontend | [Tauri command graph](graph.md#tauri-command-graph) |
| Keep a server ready or configure an agent hook | [Reusable sessions](sessions.md) |
| Give an agent a short search workflow | [Agent guide](../AGENT-GUIDE.md) |

## Build and test from source

Use `mise run build-release` to build the workspace. Build the optional
[Rust worker](../tools/ra-native/README.md) separately. Run `mise run verify` to check the project.
The tests use Python 3 to simulate a language server. See
[release automation](release.md).
