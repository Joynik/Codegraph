# Codegraph for agents

For impact analysis, start with one `codegraph impact Owner.name other_name --idle 30` from the
repository root. Batch all targets. Depth 4 already includes direct callers. Skip duplicate queries.
Group independent source checks in one round. Verify shared paths, cycles and boundary references.
For missing evidence only, reuse `--idle 30`. Report truncation.
