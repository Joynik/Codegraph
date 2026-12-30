# Language servers

[Initialization](commands.md#init) writes a settings template to `~/.config/codegraph/config.toml`
and a local override template to `.codegraph/config.toml`. Global mode and fallback settings are
active. Project settings inherit them until you uncomment a value. Codegraph loads built-in
defaults, then global settings, then local keys from the query root. Keep the project directory
`.codegraph/` private (0700) and its settings file private (0600). Use `--config PATH` to apply one
file directly over embedded defaults. Commands are argument arrays. Set `prefer_project_tsc = false`
to skip project-local TypeScript discovery. Use only trusted configurations and repositories. The
CLI runs installed tools and can execute the local TypeScript binary. Servers can write caches or
run build tools. Rust build scripts and procedural macros are disabled in initialization options,
which can reduce coverage.

Set [server idle timeouts](sessions.md#server-idle-timeouts) with `idle_timeout` in each language
server section. Set `hook_timeout_minutes` under `[session]` in either file. A local value overrides
the global value. The default is 30 minutes. See [hook behavior](sessions.md#optional-hook).

For example, to use a specific Python server, add this entry to `~/.config/codegraph/config.toml`.
Replace the example path with the path to your executable.

```toml
[python]
mode = "indexed"

[python-lsp]
enabled = true
command = ["/path/to/ty", "server"]
```

New [global settings](../config.toml) enable `agent = true` for impact, callers and callees. Local
files inherit this setting. To disable it for one project, set `agent = false` under `[global]` in
`.codegraph/config.toml`. Existing settings keep their previous behavior. Without a setting, agent
mode is off. Explicit `--agent`, `--no-agent`, `--json` or `--context` takes precedence. Safe mode
skips user settings.

Codegraph discovers only `config.toml`. Run `codegraph init --index-only` to create missing settings
files. Existing `servers.toml` files are ignored and left untouched.

## Analysis modes

Choose a mode in `[rust]`, `[python]`, `[javascript]`, `[swift]`, `[html]`, `[css]` or `[dart]`.
JavaScript shares the TypeScript graph. The CLI uses `--lang typescript` for both. In a
[selective build](modules.md#selective-builds), settings cannot add an omitted server adapter. Every
language defaults to `syntax` with `dynamic_fallback = false`. An explicit mode in global or project
settings takes precedence. To enable LSP, set both `enabled = true` and a command in the language's
`-lsp` section. Either setting can be inherited. Set `enabled = false` locally to override a global
opt-in. Without both settings or an available server, Codegraph uses the syntax graph even when the
configured mode is `indexed` or `dynamic` with the LSP backend. A server failure can leave partial
results. The watcher continues updating the syntax graph. With `--no-index`, no graph is available
for recovery. This example configures two languages.

```toml
[rust]
mode = "indexed"
dynamic_fallback = true

[rust-lsp]
enabled = true
command = ["rust-analyzer"]

[python]
mode = "dynamic"

[python-lsp]
enabled = true
command = ["ty", "server"]
```

| Value | Index and watch | Queries |
| --- | --- | --- |
| `syntax` | Tree-sitter only | Use the syntax graph without LSP |
| `indexed` | Enrich with LSP when available | Use current saved data and syntax without live requests |
| `dynamic` | Enrich with LSP when available | Ask LSP when needed and save verified local relationships |

With a watcher, `indexed` keeps server work out of queries. Without a watcher, a source change can
invalidate the saved layer. A query in `dynamic` mode can then start a server. For example, `refs`
at a declaration can confirm call sites that a later `callers` query reads from the graph. See
[semantic coverage](graph.md#semantic-coverage) for limits.

Set `dynamic_fallback = true` in any language's analysis section to let `indexed` queries use
`dynamic` when the project watcher is absent or cannot maintain that language. The default is
`false`. This setting has no effect on `syntax`, `dynamic` or an omitted mode. The next query checks
the watcher again. An idle server still counts as watched. A server kept alive by a query alone does
not. Codegraph leaves the configured mode unchanged.

Run `codegraph status` to see configured and effective modes. For example, `status --json` reports
`analysis.rust.configured`, `analysis.rust.effective`, `analysis.rust.dynamic_fallback` and
`analysis.rust.lsp_enabled`. A query with fallback can start a server after the last watcher client
disconnects.

Earlier experimental settings still accept `lsp` as an alias for `mode`, `off` for `syntax`, `index`
for `indexed` and `auto` or `adaptive` for `dynamic`.

Use `[rust-lsp].command` for the executable and arguments. The Rust LSP adapter targets
`rust-analyzer`. Changing the executable name does not change the adapter. Global and local keys
merge separately. Explicit configuration replaces both.

Dart, Rust and Python support `mode = "native"`. Each of `[rust-native]` and `[python-native]`
accepts `threads` (1–64) and `timeout` in seconds (1–86400). Set `backend = "native"` under
`[rust-dynamic]` or `[python-dynamic]` for on-demand refresh in dynamic mode. This also applies when
an indexed language switches to dynamic through watcher fallback. Indexed itself requires an enabled
server. Defaults remain `syntax`, fallback off and `backend = "lsp"`.

The optional [Rust Native worker](modules.md#optional-native-analysis) runs separately from LSP. Do
not put `codegraph-ra` in `[rust-lsp].command`. The `--rust-native` flag selects saved direct calls
and bypasses Rust LSP for that command. Cargo can execute build scripts and procedural macros in
this path. Use only trusted projects and workers.

For Rust LSP, select `indexed` or `dynamic` and enable the server before these steps.

1. Run `codegraph index --lang rust` to publish syntax first and then collect evidence.
2. Run `codegraph index --status --lang rust` to inspect coverage.
3. Run `codegraph callers function_name --lang rust` to query the graph.

A cold policy-based query can build a syntax snapshot synchronously. Static `def` supports unique
functions and resolved call positions. Static `refs` reports partial coverage of calls and IPC.
Dynamic dispatch, macro expansion, conditional compilation and complex receiver types can require
live analysis. A process effect is a candidate. Check the indicated source.

`index --syntax-only` applies to one build. It cannot forbid later live queries. `--safe` retains
its isolated, named-query restrictions. Queries and `start` with `--no-index` require a policy
allowing live access. A failed Rust startup in an indexed policy can delay another attempt for up to
three seconds. Replacing the tool changes the key.

## Settings updates

Codegraph manages `config_version` in both settings files. This number tracks the settings template
independently of the CLI version. A missing version means version 0.

The first regular command that loads an older file refreshes its examples and descriptions. The CLI
checks the version during normal parsing. It skips the merge for a current file. Global settings and
project settings update independently, including projects reopened after a long break. Use
`codegraph init --index-only --no-skill` to create missing files.

Codegraph 0.12.1 ships [template version 13](../config.toml). The CLI manages the number. Analyzer
settings live in each language section. Commands, timeouts and server options belong in
`[rust-lsp]`, `[swift-lsp]`, `[python-lsp]`, `[javascript-lsp]`, `[dart-lsp]`, `[html-lsp]` or
`[css-lsp]`. JavaScript and TypeScript share `[javascript]` and `[javascript-lsp]`. Older
`[analysis.*]` tables and server options in language sections remain readable. A command alone does
not enable LSP.

The update retains active values and inline comments, verifies the parsed values and replaces the
file atomically. Commented examples can change. Invalid files, unknown active settings and newer
versions produce an error without rewriting that file. Read-only files stay unchanged. Safe queries,
session status and stop commands skip updates. Files selected with `--config` are never migration
targets.

## Project exclusions

Codegraph skips `node_modules/`, `target/`, `__pycache__/`, `venv/` and directories containing
`pyvenv.cfg`. Hidden directories include `.venv/` and caches such as `.mypy_cache/`, `.ruff_cache/`
and `.pytest_cache/`. A normal `env/` directory stays visible.

Add rules under `[exclude]` in `~/.config/codegraph/config.toml` for all projects. Use
`.codegraph/config.toml` for additional project rules. For example, set `paths = ["generated/"]`
globally and add these project rules. Both lists apply.

```toml
[exclude]
paths = ["/legacy/", "/src/old.rs", "*.generated.ts"]
```

A leading slash anchors a rule to the project root. A trailing slash selects a directory and all its
contents. Use `legacy/` to match directories with that name at any depth. Use `old.rs` for a file
name at any depth. Patterns use gitignore syntax with forward slashes. Use `paths = []` to clear
only the additions in that file. Negation and parent traversal are unsupported.

Run `codegraph index` to refresh immediately. Watch mode detects both files. It checks global
settings every two seconds. These rules apply to discovery, graph construction and live query
results, including explicit positions. Language servers can still read dependencies independently.
Safe mode ignores both settings files but retains built-in filters. Use the normal CLI for a
filtered project.

The optional local `[index]` section accepts `respect_gitignore = true` and
`include = ["/build/keep.rs"]`. These keys override the corresponding legacy `.codegraph/index.toml`
keys. Global and project exclusions always take precedence over includes. The discovery rules still
apply when `--config` selects a separate server file.

## JavaScript and TypeScript

With the standard command enabled, Codegraph looks for Microsoft TypeScript 7+ on PATH. Check with
`tsc --version`. Older projects can keep their compiler. The server runs with `tsc --lsp --stdio`.

To try `node_modules/.bin/tsc` first, add the exact workspace root to the global configuration or an
explicit `--config` file. A project cannot grant itself trust.

```toml
[javascript-lsp]
enabled = true
command = ["tsc", "--lsp", "--stdio"]
trusted_projects = ["/absolute/path/to/workspace"]
```

Set `prefer_project_tsc = false` to skip this lookup. A custom `command` in `[javascript-lsp]`
overrides both discovery paths. Remove old `typescript-language-server` overrides.

## Dart and Flutter

Use the same settings for Dart packages and Flutter apps. Run from the package directory with
`pubspec.yaml`. Restore dependencies with `flutter pub get` or `dart pub get` in a trusted project.
The Dart SDK included with Flutter provides the language server and SDK libraries.

### Native

Use the [Dart worker](../tools/native/dart/README.md) for resolved local calls and callbacks. Set
the following values in your settings, then run `codegraph index --lang dart`. Use
`codegraph index --status --lang dart` to check the backend and incomplete files.

```toml
[dart]
mode = "native"
idle_timeout = 300

[dart-native]
timeout = 90
```

Codegraph checks `DART_SDK` first, then `FLUTTER_ROOT`, then the `dart` executable on `PATH`. Use an
absolute SDK directory such as `/opt/flutter/bin/cache/dart-sdk`. For multiple Flutter
installations, select the SDK that resolved the project. The worker reads package configuration and
never fetches dependencies. The timeout is in seconds.

The worker processes selected project files, including parts and generated Dart. Tree-sitter retains
structural information such as GoRouter routes. Local calls come from the analyzer. References to
external packages and implicit framework calls are outside the graph. Analyzer errors can leave
files partially resolved. If the worker fails, Codegraph falls back to Syntax.

Run `codegraph watch --lang dart` for repeated edits. The watcher starts the analyzer when a build
needs it. It reuses a saved index until a file changes. The first edit can therefore include startup
time. Later edits refresh affected libraries and their parts. The worker sends the changed records
and Codegraph saves small updates separately from the main index. Changing the selection or editing
a widely imported file can require a full rebuild. At each refresh the analyzer also checks imported
Dart sources outside the selection for changes. A second client must select the same SDK and worker.
Run `codegraph stop --all` before switching installations.

When all clients watch only Dart in Native mode, Codegraph groups saves for 25 ms. Other sessions
use 100 ms. These intervals exclude filesystem notification and analysis time. Codegraph can reuse
validated calls when the file records and target definitions match. Changes to the source still
require a fresh check of call names.

If a full analysis leaves the Dart worker above 384 MiB of resident memory, it releases linked
library models before publishing the result. This reduces memory during editing. The initial
analysis can still peak above this threshold, and the first edit can take longer.

After five seconds without requests, the worker can release library models while keeping the file
dependency graph. It prepares the library from the last edit and asks the Dart VM to reclaim memory
when the runtime supports it. An edit that arrives during this work waits for it to finish.

A private `dart-summaries` directory in the project cache stores up to 96 MiB of linked summaries
for reuse across sessions. If the directory is unavailable, analysis continues in memory. Codegraph
tunes garbage collection only for the Dart worker in watch mode. An existing `DART_VM_OPTIONS`
setting takes precedence.

To reuse Flutter libraries on a first index, prepare the SDK once with a trusted project that has a
current `.dart_tool/package_config.json`. Use the same worker and SDK as the watcher.

```sh
export DART_SDK="$FLUTTER_ROOT/bin/cache/dart-sdk"
codegraph-native-dart --prepare-sdk /path/to/flutter-project
```

The [worker](../tools/native/dart/README.md#prepare-flutter-libraries) stores up to 96 MiB in
`$HOME/.cache/codegraph/dart-sdk`. Set `CODEGRAPH_DART_SDK_CACHE` to use a different private
directory. Watchers read compatible summaries automatically. Only preparation updates this shared
cache. Other entries stay in the project cache.

The analyzer releases its analysis contexts after 60 seconds of inactivity or half of
`idle_timeout`, whichever comes first. The next edit rebuilds them. After `idle_timeout` seconds
(300 by default), the watcher stops the worker. The saved graph remains available. The next edit
starts a new worker. This setting is independent of the project session's `--idle` option. Set
`idle_timeout` only once for Dart, even if you also configure the language server.

Use `codegraph stop` to disconnect. The last client releases the worker and its memory. Standalone
`codegraph index` runs and on-demand queries do not retain an analyzer between commands. For
on-demand analysis, select `mode = "dynamic"` under `[dart]` and `backend = "native"` under
`[dart-dynamic]`.

### Indexed and Syntax

Use the following settings to add language server results to Syntax.

```toml
[dart]
mode = "indexed"
dynamic_fallback = false

[dart-lsp]
enabled = true
command = ["dart", "language-server", "--protocol=lsp"]
```

Syntax tracks functions, methods, generic constructors, explicit super calls and local imports.
Field and top-level initializers appear under the variable name. Use `--include-possible` to see
functions passed as positional or named arguments and calls inside deferred initializer closures.
These include Riverpod factories and route builders. Registration alone does not prove execution.

```sh
codegraph callees myProvider --lang dart --include-possible
codegraph relations route --lang dart
```

For a direct GoRouter import, route rows show the literal path, the screen name and the screen
construction site. Nested paths stay relative. The builder must return a recognizable widget
constructor through an arrow expression or a single return statement. Dynamic paths and conditional
returns do not produce route rows.

Syntax follows local imports and re-exports, including prefixes and `show` and `hide` filters. It
checks matching part directives for generated Drift tables. A cascade such as
`store..open()..save()` uses the original receiver for both calls. Primary and redirecting
constructors, constructor arguments such as `Store.new` and typed objects with a `call` method also
participate in the graph.

Syntax follows assignments, generic method results, awaited results and inherited fields. It looks
up members in the class, applied mixins and base classes. Visible extensions can resolve a method
when the receiver type is known. It can infer enum values, typed callback parameters and Riverpod
state or notifier types from explicit provider declarations. It also follows typed collection
lookups, loops and chains such as `items.where(...).toList().first`. It tracks elements of
`Iterable<T>` subclasses, `iterator.current` and simple mappings such as
`entries.map((e) => e.value).first`.

For named callback arguments, Syntax looks up the parameter by name. For example, if a method
declares `required void Function(Task) onSave`, Syntax can resolve `task.save()` inside
`onSave: (task) => task.save()` regardless of the argument order.

Syntax narrows local types after a cast, inside a matching `is` branch or switch case, and after
guards such as `if (item is! Task) return;`. It can infer a generic callback parameter from a value,
a constructor reference such as `Task.new` or a factory such as `() => Task()`.

Local functions resolve in the innermost matching block. Syntax uses both operands of arithmetic
expressions and recognizes visible constants and functions from `dart:math`. It follows declared
type bounds and substitutes type arguments when a subclass inherits a method. For example, if `Page`
extends `Base<Entry>`, a method on `Base<T>` that returns `T` yields an `Entry` on `Page`.

If `.dart_tool/package_config.json` exists, Syntax can read Dart source under the `lib` directories
of direct dependencies and Flutter's UI library. These directories can be outside the project. The
package name must match its manifest. Codegraph neither runs Pub nor launches a Dart process for
this step. Syntax reads export directives and selects declarations by the names the project uses. It
follows inherited fields and methods across package files. It uses the signatures to infer callback
parameters and distinguish external members from project extensions. Only project definitions become
graph targets. For example, Syntax can follow `event.velocity.pixelsPerSecond` through multiple SDK
declarations to a project extension on `Offset`. It reuses saved signatures when the package inputs,
imports, requested names and intermediate fields stay the same. A new index reads the dependencies
again.

Run `flutter pub get` or `dart pub get` in a trusted project to refresh package mappings. Syntax
still works without them. Conditional imports, ambiguous types, complex aliases and implicit type
arguments can leave calls unresolved. Use Indexed or Dynamic for Dart SDK type information.

Indexed mode asks the server for definitions at candidate call sites. Saved references cover
resolved calls and callbacks and report partial coverage. Use dynamic mode for live symbol
references, including uses outside calls. Generated Dart files participate when project exclusions
allow them.

## Swift

Swift support is experimental. After `swiftly init`, follow the shell setup instructions printed by
Swiftly. Check `command -v sourcekit-lsp` in a new terminal. References can be incomplete when the
Swift project lacks a build index.

For Swift packages, run from the directory containing `Package.swift`. Codegraph asks SourceKit-LSP
to finish indexing before reference and call queries. For a cold index, allow more time with
`--rpc-timeout 45 --timeout 90`. Native package definition queries skip this initial wait. Generated
packages wait for indexing at server startup, including for definition queries.

For XcodeGen projects with `project.yml` and a physical `Sources/` directory, Codegraph creates a
private Swift package under `.codegraph/swift/<workspace-id>/` on the first Swift query. Its
`Sources` link points to the original directory. Results use the original paths. A native
`Package.swift` or `buildServer.json` takes precedence. The first index build uses the startup
deadline. Increase `--timeout` for large projects.

For a single application, Codegraph recognizes simple XcodeGen target blocks with two-space
indentation. It uses `PRODUCT_MODULE_NAME` or the application target name for imports. Each
`bundle.unit-test` or `bundle.ui-testing` target can supply one distinct directory such as
`- path: Tests/Unit` or `- path: Tests/UI`. Use literal identifiers for target names and
directories. Codegraph links the original `Tests` directory and uses the project's numeric macOS
deployment target when available. It does not run tests or reproduce custom Xcode build phases.
Unsupported layouts retain syntax indexing. XCTest can require additional shared compiler modules.

### Swift module cache

Set these options in the existing `[swift-lsp]` section of either settings file. Each local key
overrides only its global counterpart. The template update moves the old top-level
`swift = ["sourcekit-lsp"]` command to `command` in this section.

```toml
[swift-lsp]
module_cache = "shared"
optimize_modules = true
# module_cache_dir = "~/Library/Caches/codegraph/swift-modules"
```

- `shared` stores compiler modules in `~/Library/Caches/codegraph/swift-modules` on macOS or
  `~/.cache/codegraph/swift-modules` elsewhere. Each project keeps its own index.
- `module_cache_dir` sets the exact shared directory. Use an absolute path or `~/` followed by a
  folder name. Codegraph creates missing directories. The final folder must be private (0700), owned
  by you and not a symbolic link. An invalid custom location reports an error. If the default
  location is unavailable, Codegraph leaves cache placement to the compiler.
- `project` keeps modules under the generated package in `.codegraph/swift/` and ignores the shared
  path. Changing locations does not move or delete existing caches.
- `optimize_modules` uses the detailed Clang module format for both preparation and indexing. Set it
  to `false` to use the toolchain defaults if your Swift toolchain rejects the flags.

These options apply to generated packages with the default `sourcekit-lsp` command. Native packages,
custom server commands and `SWIFTPM_MODULECACHE_OVERRIDE` retain their own settings.

The generated package treats `Sources/` as one executable target and can add supported unit and UI
test targets. It cannot reproduce arbitrary target graphs, build flags or external Xcode
dependencies. Use a compatible build server for those projects. Swift references and calls remain
partial because synchronization cannot verify target coverage.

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
| SourceKit-LSP | [Swift toolchains](https://www.swift.org/install/macos/) | [Swiftly](https://formulae.brew.sh/formula/swiftly) |

## Error logs

Group related failures by `operation_id`. For server errors, check the numeric RPC code and attempt.
Read requests retry content changes (-32801) and server cancellations (-32802) up to twice within
the original deadline.

Enable errors in the global or private project configuration. Set the local value to false to
override a global opt-in. Each project writes only to its own `.codegraph/logs/`. Directories use
mode 0700. Codegraph checks the settings again when handling an error.

```toml
[logging]
enabled = true
```

Each line of `errors.jsonl` contains a Unix timestamp in milliseconds, PID, CLI version, stage and
error category. Raw messages, arguments, environment, source and paths are excluded. A process can
report a failure at more than one stage. Invalid CLI syntax is handled before logging. Files use
mode 0600. At 1 MiB, the previous file becomes `errors.1.jsonl`. Logging is best effort. Invalid
settings, a busy writer or unsafe permissions can drop an event. The CLI keeps its normal output and
exit status.

## Query journal

Enable the journal locally in `.codegraph/config.toml` or set global defaults.

```toml
[journal]
enabled = true
include_responses = false
retention_days = 7
```

Each query writes one JSON line under `.codegraph/journal/`. Files use the UTC day number since the
Unix epoch. Set `retention_days` to a positive integer including today. The default is seven. The
next enabled query deletes earlier daily files. Each day has an 8 MiB limit. A busy or unsafe
destination can drop events. Setup commands and CLI parsing failures are excluded.

`--safe` skips the journal by default. For a diagnostic session, set
`export CODEGRAPH_JOURNAL_SAFE=1` and enable `[journal]` with `enabled = true` in the private
project config. Use `unset CODEGRAPH_JOURNAL_SAFE` to stop capture. Safe entries report
`safe: true`, `index: "memory"`, timing and outcome. They omit targets and responses even with
response capture enabled. Analysis still ignores the saved graph and LSP.

Regular entries contain target names, query options, elapsed microseconds, output bytes and exit
code. Graph queries also report index availability and routing timings. When CODEGRAPH_SESSION is
set, its hash helps correlate requests. Counts include human and automated CLI calls. The assessment
describes the query only. An answered query returned evidence, partial means coverage was limited,
empty means no matches, and failed means no usable result after an error. Check `reason` for
details. `test_sites` counts test locations summarized separately from `result_rows`. A positive
count contributes to the assessment even when all callers are tests. `depth_limit_reached` records
whether a graph edge reached the requested depth. This alone does not make the response partial or
prove that more edges exist beyond that depth. `task_success` stays null because the CLI cannot
observe the final task.

Enable `include_responses` only when needed. It stores the rendered query report up to 256 KiB.
Larger reports get an omission flag. Symbol names alone can be confidential. Review the journal
before sharing it. Disabling capture does not erase existing files.

## Diagnosing a slow query

Use `--timings` for group startup and query durations. When error logging is enabled, a failed RPC
adds an `lsp_request` event with the language, fixed method name, request ID, indexing flag, elapsed
milliseconds, effective request limit and remaining overall time. A failed readiness wait uses
`workspaceReady`. A timeout with time left points to the individual request limit. Zero remaining
time indicates that the overall deadline expired. Request IDs are local to one server process. A
related `lsp_query` event describes the failed high-level operation.

## HTML and CSS

Tree-sitter reads HTML, HTM and CSS files, including CSS in HTML style blocks. Use
`codegraph relations stylesheet`, `relations script`, `relations css-import` or
`relations selector-candidate`. A blank destination means that Codegraph could not resolve a local
file. Class and ID matches use inline styles and reachable imports. They indicate possible matches.
Codegraph does not evaluate the cascade or run JavaScript. Use `def FILE:LINE:COLUMN` at a link or
`refs FILE:1:1` for incoming resource links.

For optional LSP support on macOS, install Node.js and Visual Studio Code. In the
[settings template](../config.toml), select `indexed` or `dynamic` under `[html]` and `[css]`.
Uncomment both `enabled` and `command` in each corresponding server section. Adjust the paths if VS
Code is installed elsewhere. Codegraph starts its own server processes. The editor can stay closed.

Run `codegraph index`, then inspect `codegraph relations lsp-link` and
`codegraph relations lsp-property`. A server may report the same link as Tree-sitter. Count unique
source and target pairs when measuring coverage.

### Trace a script through the DOM to CSS

The DOM is the document tree a browser exposes to JavaScript. Run these commands after indexing.

```sh
codegraph relations dom-target
codegraph relations dom-style
codegraph relations class-change
codegraph relations class-style
```

A `dom-target` row links a script query to the start of the matching HTML tag name. Use that
destination as the source of a `dom-style` row to find a matching CSS selector. Use
`def FILE:LINE:COLUMN` at either source and `refs FILE:LINE:COLUMN` at a destination. Positions
start at one. For example, a script can select the first button in a panel.

```text
document.querySelector(".panel button") -> <button class="save"> -> .save
```

Inline scripts, linked scripts and static module imports share the current page. Codegraph follows
document queries by ID, class, tag and selector. It can evaluate simple string concatenations,
template substitutions and local bindings with no detected reassignment. Unknown expressions stay
unresolved.

Selectors support descendants, children, adjacent and general siblings, attribute tests, `:is()`,
`:where()`, `:not()` and common structural pseudo-classes. For `:nth-child()` and `:nth-of-type()`,
use a positive integer, odd or even. A single query returns the first match in source order.

| Relation | What it connects |
| --- | --- |
| `dom-event`, `event-handler` | An event registration to an element and that element to a resolved handler |
| `dom-write`, `dom-attribute`, `dom-html` | Style, attribute or innerHTML writes to their target |
| `class-change`, `class-style`, `attribute-style` | Class operations and possible new selector matches after class or attribute changes |
| `fragment-source` | An innerHTML write to the textarea supplying its initial markup through .value |
| `css-variant` | A Tailwind custom variant declaration and its name |
| `generated-child`, `generated-target`, `generated-style` | Possible children, query targets and styles from createElement or static innerHTML fragments |
| `component-style`, `template-event` | Static template elements, their styles and event bindings |

The same document matcher accepts native tags in JSX and TSX files and HTML-like templates in Vue
and Svelte files. Use literal class names and local named handlers. Codegraph reads local stylesheet
imports and inline styles. It does not run framework compilers, expand component trees, or resolve
arbitrary props and reactive expressions. The optional VS Code servers provide HTML and CSS
evidence, not framework type checking.

Text inside HTML `textarea` and `title` elements stays out of the static DOM. For example,
`panel.innerHTML = input.value` can create possible children when both elements resolve on the same
page. Codegraph uses the initial markup and cannot predict user edits.

Treat generated nodes and changes as possible outcomes. Codegraph does not execute scripts, evaluate
arbitrary control flow, or compute the CSS cascade. It skips unsupported predicates such as hover.
Large documents have bounded matching work.
