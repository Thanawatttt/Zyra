# Zyra project instructions

- Keep the Rust terminal and workspace tooling native. Keep network and filesystem operations off the terminal thread.
- Keep model-facing tool schemas compact. Validate full file revisions before writes and route filesystem edits through the checkpoint journal.
- Keep complete provider tool exchanges paired in history. Record side effects before dispatch and reconcile unfinished claims before allowing retries.
- Run `cargo fmt --all -- --check`, `cargo clippy --locked --all-targets -- -D warnings`, and `cargo test --locked` before publishing changes.
- Use local providers and temporary workspaces for automated tests. Keep credentials out of fixtures and logs.
- Update `PROGRESS.md` with the exact platforms, tests, and benchmark conditions you verified.

