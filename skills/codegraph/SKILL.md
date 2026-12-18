---
name: codegraph
description: Trace direct and indirect callers with the Codegraph CLI when assessing the impact of changing or removing symbols.
---

# Codegraph for agents

Batch targets at the repository root in one
`codegraph impact Owner.name other_name --compact --max-tokens 2000`. Read each target separately.
At each depth, `←` lists callers, `|` separates siblings and commas group sites. Trace every branch
through shared callers (`*`) and flag cycles (`↻`) and limits (`!`). Verify side effects, UI links
and tests with focused source reads. Report omissions.
