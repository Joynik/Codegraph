# Codegraph for agents

Start at the repository root with one
`codegraph impact Owner.name other_name --context 1 --max-tokens 2000 --idle 30`. Batch all targets.
Depth 4 includes direct callers. Read the numbered snippets first. Verify shared paths, cycles and
side effects with small source ranges in one round. For missing links and UI boundaries, search
exact symbols in relevant directories. Avoid broad patterns and repeated reads. Report truncation.
