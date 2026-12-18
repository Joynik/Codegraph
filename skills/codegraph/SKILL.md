---
name: codegraph
description: Trace callers before changing or removing symbols.
---

# Codegraph

Batch targets from the repository root with
`codegraph impact Owner.name other_name --max-tokens 2000`.

Trace each caller chain. Verify side effects, UI links and tests in source. Report gaps and cycles.
