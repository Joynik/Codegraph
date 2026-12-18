---
name: codegraph
description: Trace callers before changing or removing symbols.
---

# Codegraph

Batch targets from the repository root with `codegraph impact Owner.name other_name --agent`.

Add `--effects` for state changes. Verify gaps, UI links and tests at the cited lines. Report
cycles.
