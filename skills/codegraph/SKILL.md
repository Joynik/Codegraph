---
name: codegraph
description: Trace callers before changing or removing symbols.
---

# Codegraph

Start at the project root with `codegraph impact Owner.name` for one key function. Add `--effects`
for state changes. Use the project index by default. Avoid `--safe` and `--no-index` unless explicitly
requested. Query another symbol only for an unresolved link.

For each requested scenario, trace the caller through the relevant branches. Read the cited ranges
to recover abbreviated conditions. State the exact acceptance rules, exceptions and skipped cases
that change the result. Check whether the caller actually reaches each helper.

For mutations, verify the order of checks, recorded state, writes and cleanup. Follow failure and
recovery separately. Check which protections apply to each path. Treat `shared?` as a separate
caller. Verify execution order in source, especially inside loops and handlers.

For Python multi-path operations, explicitly compare shared helpers, protections, persisted state, and recovery behavior before answering.
Before answering, check each question against source and regression tests. Cite the decisive lines
and tests. Keep the answer concise. Flag gaps and relevant cycles.
