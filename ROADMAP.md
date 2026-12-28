# Roadmap

## Remaining (requires external environments or additional dependencies)

1. Validate the release binaries and installers on Rocky Linux, ARM64 Linux, macOS, FreeBSD, and SSH terminals (including `tests/terminal.rs`, Unix permission restore, and `setrlimit` tests), and run reproducible-build comparisons across clean hosts.
2. Exercise LSP interoperability against additional real language servers beyond `rust-analyzer`.
3. Add more Tree-sitter grammars beyond the 11 currently bundled in `Cargo.lock` when updating dependencies.

## Implemented and verified on Windows (see [PROGRESS.md](PROGRESS.md))

- Metadata-aware transaction journal, crash-injection recovery tests, unified patches (`apply_patch`), and safe contextual anchor relocation (`relocate_anchor`).
- Session v2 schema with previews, pin/archive/fork/delete workflows, persistent tasks, richer session browser UI, and queued-action controls.
- Native shell-free pipelines, background jobs, plain + JSON compiler diagnostics, and OS-enforced memory/CPU process policies.
- Incremental repository index with import extraction and dependency ranking.
- MCP stdio client, ACP stdio server (`--acp`), hooks (`pre_edit`, `post_edit`, `pre_command`), reusable markdown skills, and budgeted subagent permission guard.
- Configurable keybindings (`[bindings]`), integrated task pane (`Ctrl+T`), fenced code-block syntax highlighting, tool-card `/output` and `/diff` links, and release packaging (`scripts/package-release.ps1`).

