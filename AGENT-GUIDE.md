# Codegraph for agents

Use ordinary search for text and business rules. For indirect dependencies, batch all targets in one
`codegraph impact Owner.name other_name` from the repository root. Depth defaults to 4. Add
`--idle 30` only for follow-up queries. Use `callers --depth 1` for direct calls, `refs` for uses
and `def` for definitions. Resolve ambiguity with `file:line:column` (one-based). Read the relevant
source ranges. Preserve recursive and shared paths. Verify callback hints, dynamic dispatch and
cross-language boundaries. Report any truncation.
