# Zyra development handoff

The user requested a native terminal coding agent named Zyra and changed the implementation language to **Rust**, with **Windows as the current development environment**. Linux, especially Rocky Linux over SSH, remains a deployment target. Continue in this workspace and build on the implementation already present. The original request is broader than the current release.

## Current implementation

- Rust 2024 app with a Cargo lockfile. The workspace was empty at the start. The installed development toolchain reported Rust and Cargo 1.100.0 for x86-64 Windows MSVC.
- Crossterm and Ratatui terminal UI with Midnight Violet accents, grapheme-aware editing, multiline input, slash commands, session browsing, approvals, queued prompts, and bounded scrollback. The worker owns network, database, and workspace operations.
- Chat Completions, Responses, and Anthropic request adapters. Streaming validates complete tool calls before dispatch. Retries, cancellation, non-streaming fallback, and a durable side-effect ledger are implemented.
- Native workspace traversal, ignore rules, literal and regex search, anchored reads, read-only batching, full-revision Hashline editing, and Tree-sitter symbol reads and replacement.
- SQLite WAL sessions, deterministic context compaction, model usage counters, captured command output, and content-addressed checkpoint recovery. Structured commands use an argument vector and bounded stdout/stderr captures.
- Persistent configured LSP clients. The latest patch synchronizes candidate documents before rename and validates returned document versions. The real rust-analyzer cross-file rename integration test now passes on Windows.
- Windows and POSIX install scripts, a Windows-to-musl build script, a CI workflow, benchmarks, and an MIT license. See README.md for usage and ROADMAP.md for open work.

## Verified in the previous turn

- Windows unit suite passed 21 tests, including Hashline collisions, CRLF and Unicode, stale revisions, transactional rollback, and interrupted journal restoration.
- The local mock provider end-to-end scenario passed on Windows with HTTP 429 recovery, incomplete SSE argument rejection, native search and anchored reads, a revision-checked edit, structured `cargo check --workspace --offline`, and session resume. A subsequent fixture update also streams duplicate tool-call IDs in a completed response. Rerun the full suite on the latest tree to verify that update together with the LSP patch.
- `cargo test --locked --test language_server -- --ignored --nocapture` passed the real cross-file rename test after the LSP fix. The `rust-analyzer` and `rust-src` components were installed for the test.
- `cargo fmt --all -- --check` passed at handoff. Clippy passed before the last LSP patch. Run it again on the current tree.
- Windows release build, PowerShell install and uninstall, and a real Windows pseudo-terminal smoke test passed on an earlier revision. The terminal test opened `/resume`, selected the session, and exited with Ctrl+D, restoring the alternate screen.
- Linux musl release binaries for x86-64 and ARM64 were cross-compiled from Windows using Zig 0.17.1 for C and rust-lld for linking. The binaries are under `target/<triple>/release/zyra`. Rebuild from the latest source before distribution. The checked-in PowerShell wrapper matches the successful manual toolchain setup and still needs an end-to-end run. Rocky Linux runtime, macOS, FreeBSD, SSH, and the Unix PTY integration test still need runtime verification.
- An earlier Windows release benchmark measured 1.81 s for the first `--version` process in that run and 14.33 ms mean over 20 warm launches. The same run measured 54.19 ms to traverse 1,000 files, 17.98 MiB/s for a full search miss, and 8.90 µs for an in-memory Hashline edit. The first process figure is a single sample with an uncontrolled filesystem cache. A separate idle Windows PTY smoke test measured a working set of 12,517,376 bytes before provider use.

## Resume here

1. Read AGENTS.md and run the current Windows verification gates.

   ```powershell
   cargo fmt --all -- --check
   cargo clippy --locked --all-targets -- -D warnings
   cargo test --locked
   cargo test --locked --test language_server -- --ignored --nocapture
   cargo build --release --locked
   ```

2. Exercise `scripts/build-musl.ps1` and verify the binaries and installer on Rocky Linux when an environment is available. The Unix PTY smoke test lives in `tests/terminal.rs`.
3. Create and maintain PROGRESS.md. It was requested in the original brief and is still missing. Record current verification runs there, along with environment and benchmark methodology.
4. Work through ROADMAP.md in testable increments. Prioritize large-repository performance, recovery under external filesystem changes, and provider interoperability before expanding the command surface. Significant remaining work includes MCP, ACP, subagents, native pipelines and background jobs, incremental repository indexes, unified patches, and safe anchor relocation.

## Invariants to preserve

- Every filesystem write must pass workspace permissions, full-revision validation, and the checkpoint journal. A short line hash identifies a line only within the validated snapshot.
- Keep complete tool-call and tool-result pairs in provider history. An unfinished durable ledger entry represents an unknown side effect and must not trigger automatic replay.
- Keep blocking file, network, SQLite, and process work off the terminal thread. Use user-owned configuration for trusted executables and language servers.
- Use local mocks for default integration tests. Keep credentials and machine-specific artifacts out of source control.

