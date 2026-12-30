# Queries

See the [agent guide](../AGENT-GUIDE.md). Run inside a trusted project or pass the subproject
directory.

```sh
codegraph impact ExampleClass.exampleMethod exampleFunction --context 1 --max-tokens 2000
codegraph callers ExampleClass.exampleMethod --depth 2
codegraph refs src/Example.tsx:109:14 --json
codegraph def exampleFunction
codegraph callees ExampleClass.exampleMethod --depth 1
```

## Choose the evidence source

| Effective mode | What a query can use |
| --- | --- |
| `syntax` (default) | Local rules, call edges and bridges from the selected providers |
| `indexed` | The local graph and current saved evidence, without live requests |
| `dynamic` | The graph, saved evidence and live requests when needed |

Check `codegraph status --json` before requesting a live check. With an enabled server and an
effective `dynamic` policy, `--no-index` bypasses the graph. It cannot enable a server or change the
configured mode. With `syntax` or effective `indexed`, a server-only query fails. An indexed
language can switch to Dynamic through [watcher fallback](servers.md#analysis-modes).

Use `--safe` for an isolated, in-memory check of a named call tree. Dart queries in this mode skip
external packages, so calls that need external type information may be missing. For direct Rust
calls, the [Native worker](modules.md#optional-native-analysis) supplies a separate saved result.

## Select targets

Batch across languages from the repository root. Codegraph groups targets by the nearest project
marker and language. Name routing uses declaration hints. Live queries can also request document
symbols. Use `--lang`, `--root` or a file position to disambiguate. File arguments are relative to
`--root` or the current directory. Reported paths are relative to the search root or the detected
parent workspace. Repeated paths have aliases such as `@1`. Lines and Unicode scalar columns start
at one. The wire format uses zero-based UTF-16. A compact suffix such as `a.rs:10:4,14:8` records
two sites. JSON preserves individual rows.

Use `refs` for references outside the original definition. For JavaScript and TypeScript, a live
query can ask the language server for imported bindings when it can locate the definition. It
removes duplicate reference locations and keeps distinct uses on the same line.

Use `callers` for incoming calls and `callees` for outgoing calls when supported. The number before
an arrow is the distance from the target. A shared node is expanded only once per target. `impact`
adds a definition line and checks references at the root and at nodes with no incoming calls. A
reference can be a callback registration. Verify its execution in source. For simple positional
Python arguments, `callback?` flags possible invocation lines using the receiver definition and
parameter references. Complex argument binding and indirect calls can be missed. Check dynamic
dispatch and other language boundaries in source. See [Tauri support](graph.md#tauri-command-graph)
for IPC coverage.

- `--depth 4` limits call traversal to four edges by default.
- `--max-results 60` limits rows across all targets before text grouping. Omitted counts cover
  discovered rows only. With compact text and a token cap, omitting this flag allows up to 60 rows
  per requested target and 2,000 overall. An explicit limit always applies to the batch. Deeper
  branches can remain unexplored.
- `--tests` expands test sites in incoming trees. Otherwise heuristic test paths and Rust test
  modules contribute counts and traversal stops at those tests.
- `--timeout 45` bounds server waits in seconds per workspace.
- Exit 0 indicates a completed query within requested depth. Exit 1 indicates startup failure. Exit
  2 covers invalid arguments, query errors and partial output.

## Source context and output budget

Use `--context N` to show each site and up to N surrounding lines on both sides (1–20). By default,
0 disables snippets. Overlapping ranges share one numbered excerpt per file. Text headers such as
`[@1]` refer to the path aliases above the results. JSON adds a `context` object keyed by path and
one-based line number.

`--max-tokens N` limits the whole standard output to 3 × N UTF-8 bytes (32–1,000,000). This
approximation includes formatting and the final newline. Model token counts vary. Standard output
has no cap unless a budget or output profile sets one. The short `cg` command defaults to 2,000
estimated tokens for text call trees and references. The cap does not cover diagnostics on stderr,
other tools or agent context.

Rows take priority over snippets. Matching lines take priority over their neighbors. When rows must
be dropped, targets share the budget in rounds. Text and JSON keep complete rows and lines. Exit 2
indicates a partial result. Check `omitted` for missing rows and `omitted_context_lines` for omitted
lines around retained sites. If even metadata exceeds the budget, JSON returns a minimal truncated
result with an error count.

## Compact text for agents

```sh
codegraph impact ExampleClass.exampleMethod exampleFunction --compact --max-tokens 600
codegraph impact exampleFunction --depth 6 --compact --focus ExampleClass.exampleMethod
codegraph callers exampleFunction --compact --include-possible
```

`--compact` groups calls by target, direction, depth, parent and file. Read
`2←g exampleFunction @1 ExampleView 109:14` as a static call to exampleFunction from ExampleView at
line 109, column 14 in file @1. First-level calls can omit the parent already named in the target
heading. Compact call trees fold unique aliases of the same method. Methods can inherit the owner
from a qualified heading when the short name is unambiguous in that group. A pipe separates
siblings. Commas separate sites. The suffixes `g`, `l`, `n` and `ipc` indicate local graph evidence,
a live or saved LSP result, a Rust Native call and a Tauri command respectively. A trailing `!`
marks the depth limit, `*` a shared node and `↻` recursion. Question marks mark possible callbacks.

Compact text keeps the definition location and omits its source text. For IPC it shows the command,
frontend symbol and frontend location. Use ordinary text or `--json` to get the backend and
registration locations. The CLI rejects `--compact` together with `--json`.

When the byte budget forces compact text to drop rows, each target gets a turn. Multi-target queries
prioritize definitions, the focused symbol and direct links. Later rows favor targets with less
accumulated text. A single target prioritizes IPC links after definitions and focus. This only
applies to discovered rows. Increase `--max-results` if traversal stops early.

`--focus SYMBOL` keeps the relationship list and restricts excerpts to matching result symbols. Use
the full symbol name, including any owner omitted by compact grouping. If no label matches, no
excerpt appears. The default radius with focus is one line, including when `--context 0` is
specified. Use `--context N` to increase it.

## Partial results

A syntax-only `refs` lookup at a function declaration covers resolved calls and IPC sites. It exits
with code 2. In JSON, inspect both `rows` and `errors`. With matches the status is `partial`. With
no matches the status can be `error`. Neither outcome proves the symbol is unused.

If a server fails, Codegraph can add resolved static sites from a current index for named call trees
or an exact definition position. It retains the failure, returns exit status 2 for partial results
and never caches them. Missing edges are unknown. Test site counts use the larger observed count if
both sources supplied a count.

## Qualified methods

For Rust, `example.save` can also name a free function in `example.rs` or `example/mod.rs`. This
uses the file name. For ambiguous names, use an exact definition position.

For indexed impact, callers and callees, an unknown owner can resolve to a single method with the
exact requested name. Text prints the correction. JSON includes a `corrections` map. A known owner
or a second definition prevents this substitution.

In compact batches, a qualified method can identify a bare name with multiple definitions. Codegraph
shows the selected owner when just one candidate is directly linked to a qualified target and its
full method name is unique. Use an exact position to select another definition.

When a named lookup fails, `try` lines or JSON `suggestions` provide up to three indexed locations.
Codegraph checks spelling and compound names such as `save_item` and `saveItem`. It can suggest a
name with one extra or missing word. Verify the location before retrying. Codegraph never runs a
suggestion automatically.

## Evidence for agents

`codegraph impact Example.method --agent` keeps the compact tree and adds short source excerpts from
the current working tree. The number is the site line. A positive enclosing if condition can precede
a call. Excerpts can span lines, omit function bodies and stop at an ellipsis. They are evidence for
inspection, not a complete control-flow or reachability analysis. Use `--focus` to narrow excerpts
and `--max-tokens` to change the 2,000 token estimate. The cap uses three UTF-8 bytes per estimated
token. It cannot predict a model's billing.

Rust excerpts can include a `before` hint for earlier fallible setup in the same function. It can
link to a method in the same implementation, a field assignment, a local type declaration or an
adjacent map lookup. Hints cover selected syntax only. Verify control flow at the cited lines.

Agent excerpts show simple Rust match patterns and their lines for calls inside a branch. The
pattern names the branch and its fields. Check guards in source. An effect summary under a matching
definition shares its location. Excerpts fold multiline indentation before clipping.

In an agent batch, `#1` labels a shared edge on its first occurrence. Later targets reuse `#1` with
their own depth and traversal markers. Identical excerpts from one file share a comma-separated list
of line numbers.
