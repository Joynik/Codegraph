# Changelog

## Unreleased

### Added

- Query definitions, references, incoming and outgoing calls, and change impact from local language
  servers in compact text or JSON.
- Batch symbols per workspace, configure server commands and limit query output.
- Route mixed-language targets, share output space across symbols and abbreviate repeated paths.
- Request temporary language server reuse with `--idle` and inspect Python callback hints.
- Show merged source excerpts with `--context` and cap text or JSON with `--max-tokens`.

### Fixed

- Reuse language servers across Codex shell calls without requiring Unix socket access.
