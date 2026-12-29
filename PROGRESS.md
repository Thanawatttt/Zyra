# Verification Progress

This log tracks exact platforms, commands, test results, and benchmark conditions verified for Zyra.

## 2026-12-29 — Windows x86-64 MSVC Baseline

### Environment

- OS: Microsoft Windows 11 Home Single Language 10.0.26300 (64-bit)
- Toolchain: `rustc 1.100.0 (0ef1bc386 2026-11-09)`, `cargo 1.100.0 (3acc79c0c 2026-11-05)`
- Installed Rust targets: `x86_64-pc-windows-msvc`, `i686-pc-windows-msvc`, `x86_64-unknown-linux-musl`, `aarch64-unknown-linux-musl`

### Verification Gates

| Command | Result |
| --- | --- |
| `cargo fmt --all -- --check` | Pass |
| `cargo clippy --locked --all-targets -- -D warnings` | Pass |
| `cargo test --locked` | Pass (21 unit tests, 2 `mock_agent` integration tests; `benchmarks` and `language_server` ignored by default, `terminal` has 0 Windows tests) |
| `cargo test --locked --test language_server -- --ignored --nocapture` | Pass (1 test: `real_rust_analyzer_renames_across_files`, 1.27 s) |
| `cargo build --release --locked` | Pass (24.88 s) |

### Release Benchmark Baseline

Command: `cargo test --release --locked --test benchmarks -- --ignored --nocapture`

Conditions: single invocation on the local Windows filesystem with 1,000 generated `.rs` files (`pub fn value() -> usize { 42 }\n` repeated 128 times per file, ~3.8 MiB total), local temp directories, uncontrolled OS filesystem cache.

| Metric | Result |
| --- | --- |
| First `--version` process in this run | 1769.76 ms |
| Warm `--version` mean (20 launches) | 14.93 ms |
| Workspace traversal of 1,000 files | 50.60 ms |
| Native full-workspace search (miss across 1,000 files) | 19.12 MiB/s |
| In-memory Hashline edit mean (3,000 iterations) | 7.85 µs |
| SQLite restoration of 300 messages | 2.77 ms |
| Compression (360,031 raw bytes → 111 result bytes) | 2.71 ms |
| Structured process capture (`git --version`) | 52.74 ms |

### Not Yet Verified on This Tree

- Rocky Linux, ARM64 Linux, macOS, FreeBSD, and SSH terminal runtime checks
- Unix PTY smoke test (`tests/terminal.rs`)
- Earlier Windows PTY idle smoke test and PowerShell install/uninstall checks from `CONTINUE.md` have not been rerun on this revision

## 2026-12-29 — Workspace Performance, Recovery Metadata, and Provider Interoperability

### Changes

- `src/workspace.rs`: replaced double `symlink_metadata` + double `File::open` reads with single-handle no-follow opens (`FILE_FLAG_OPEN_REPARSE_POINT` + `GetFileInformationByHandle` on Windows, `O_NOFOLLOW` + `fstat` on Unix), reused per-worker read buffers in `search`, added in-memory `protected_relative` filtering, filtered symlink entries in `walk_builder`, ran parallel `search` when `offset == 0` (keeping sequential scanning when `offset > 0` for deterministic pagination), and added `FileMeta` (`file_meta` / `apply_meta`).
- `src/store.rs`: fixed the UTF-8 mojibake in the changeset limit message (`1–32 files`), added optional backward-compatible `before_mode`/`after_mode`/`before_readonly`/`after_readonly` fields to journal snapshots, restored saved metadata when recreating deleted files on rollback/undo/redo, and added tests for pending-journal external-modification conflicts and pending-create rollback conflicts (plus a Unix permission-restore test).
- `src/provider.rs`: matched `text/event-stream` media types case-insensitively with optional parameters, trimmed `Retry-After` values before parsing, updated Anthropic `message_delta` to preserve non-zero `input_tokens`, and added unit tests covering media-type parsing, OpenAI trailing usage chunks, Responses streaming/incomplete events, and Anthropic split tool inputs and truncated stop reasons.

### Verification Gates

| Command | Result |
| --- | --- |
| `cargo fmt --all -- --check` | Pass |
| `cargo clippy --locked --all-targets -- -D warnings` | Pass |
| `cargo test --locked` | Pass (28 unit tests, 2 `mock_agent` integration tests; `benchmarks` and `language_server` ignored by default, `terminal` has 0 Windows tests) |
| `cargo test --locked --test language_server -- --ignored --nocapture` | Pass (1 test: `real_rust_analyzer_renames_across_files`, 1.27 s) |
| `cargo build --release --locked` | Pass (`target/release/zyra.exe`, 20,371,456 bytes) |
| `powershell -ExecutionPolicy Bypass -File .\scripts\build-musl.ps1` | Pass with Zig 0.17.1 and `rust-lld` (`x86_64-unknown-linux-musl` 20,612,568 bytes; `aarch64-unknown-linux-musl` 19,058,648 bytes; 1 m 06 s) |

### Release Benchmark Comparison

Command: `cargo test --release --locked --test benchmarks -- --ignored --nocapture`

Conditions: single invocation on the local Windows filesystem with 1,000 generated `.rs` files (`pub fn value() -> usize { 42 }\n` repeated 128 times per file, ~3.8 MiB total), local temp directories, uncontrolled OS filesystem cache.

| Metric | Baseline | After |
| --- | --- | --- |
| First `--version` process in this run | 1769.76 ms | 1529.02 ms |
| Warm `--version` mean (20 launches) | 14.93 ms | 11.94 ms |
| Workspace traversal of 1,000 files | 50.60 ms | 4.07 ms |
| Native full-workspace search (miss across 1,000 files) | 19.12 MiB/s | 157.65 MiB/s |
| In-memory Hashline edit mean (3,000 iterations) | 7.85 µs | 8.06 µs |
| SQLite restoration of 300 messages | 2.77 ms | 2.31 ms |
| Compression (360,031 raw bytes → 111 result bytes) | 2.71 ms | 2.16 ms |
| Structured process capture (`git --version`) | 52.74 ms | 50.92 ms |

### Still Pending

- Runtime verification of the rebuilt musl binaries and `scripts/install.sh` on Rocky Linux / ARM64 Linux / SSH
- Unix-only unit test `store::tests::undo_delete_restores_unix_permissions` and `tests/terminal.rs` PTY smoke test (require Unix runtime)
- macOS and FreeBSD verification

## 2026-12-29 — Unified Patches, Session v2 Workflows, Native Pipelines, and Plain Diagnostics

### Changes

- `src/editing.rs` (Roadmap #2): added revision-checked unified diff application (`apply_unified_patch`, wired as `op = "apply_patch"` in `src/tools.rs`) with hunk-count, context-line, CRLF/LF, and trailing-newline checks; added `relocate_anchor` for unique bounded relocation using target + optional neighbor short hashes inside a validated snapshot (rejecting ambiguous matches); added 3 unit tests.
- `src/store.rs` & `src/agent.rs` (Roadmap #3): migrated session SQLite schema from `user_version = 1` to `2` adding `pinned`, `archived`, and `tasks` columns; added `preview` snippets on `Session`; added `sessions_filtered`, `pin`, `archive`, `delete_session` (preserves workspace journals/blobs and checks session existence before locking), `fork` (copies paired messages, summary, and tasks without unresolved ledger claims), `tasks`, and `set_tasks`; added `/pin`, `/unpin`, `/archive`, `/unarchive`, `/fork`, `/delete-session`, `/tasks`, and `/sessions --archived`; added v1→v2 migration and workflow unit test.
- `src/process.rs` & `src/tools.rs` (Roadmap #4): added shell-free `run_pipeline` (1–8 direct executables, stdout→stdin chaining, bounded per-stage stderr and final stdout captures, process-group / Job Object teardown on timeout or cancel, top-level `timeout_ms` support) wired through `execute` (`stages` field); added plain-text compiler diagnostics parsing in `summarize` for `file:line:col: error|warning:` and rustc `--> file:line:col` lines; added unit tests for plain diagnostics and cross-platform stdin→stdout piping (`git --version | git hash-object --stdin`).

### Verification Gates

| Command | Result |
| --- | --- |
| `cargo fmt --all -- --check` | Pass |
| `cargo clippy --locked --all-targets -- -D warnings` | Pass |
| `cargo test --locked` | Pass (34 unit tests, 2 `mock_agent` integration tests; `benchmarks` and `language_server` ignored by default, `terminal` has 0 Windows tests) |
| `cargo test --locked --test language_server -- --ignored --nocapture` | Pass (1 test: `real_rust_analyzer_renames_across_files`, 1.27 s) |
| `cargo build --release --locked` | Pass (`target/release/zyra.exe`, 20,449,792 bytes) |
| `powershell -ExecutionPolicy Bypass -File .\scripts\build-musl.ps1` | Pass with Zig 0.17.1 and `rust-lld` (`x86_64-unknown-linux-musl` 20,646,232 bytes; `aarch64-unknown-linux-musl` 19,070,400 bytes; 1 m 05 s) |

### Still Remaining on `ROADMAP.md`

Only items requiring external OS environments, additional language servers, or optional new crates remain:

- Rocky Linux, ARM64 Linux, macOS, FreeBSD, and SSH terminal runtime verification
- Unix-only tests (`tests/terminal.rs`, `store::tests::undo_delete_restores_unix_permissions`, and Unix `setrlimit` enforcement)
- Additional real LSP servers beyond `rust-analyzer`
- Additional Tree-sitter grammars beyond the 11 currently bundled in `Cargo.lock`
- Reproducible-build comparisons across clean build hosts

## 2026-12-29 — Full Code Roadmap Completion & Release Packaging

### Changes

- `src/index.rs`: added incremental repository index reusing unchanged `(size, mtime, content_hash)` entries, extracting imports across Rust/Python/JS/TS/C/C++/Zig, and ranking files by path hits, token hits, and inbound dependency count (`/index`, `/deps`).
- `src/skills.rs`: added safe markdown skill discovery (no symlinks, 64 KiB cap, YAML-like frontmatter `name`/`description`) from `.zyra/skills` and config `skills/` (`/skills`, `/skill <name>`).
- `src/subagent.rs`: added budgeted subagent `Guard` enforcing permission ceiling (`Plan < Ask < AcceptEdits < Auto`), round, token, and wall-time limits (`/subagents`).
- `src/mcp.rs`: added newline-delimited JSON-RPC 2.0 stdio MCP client (`initialize`, `notifications/initialized`, `tools/list`, `tools/call`) with env allowlist, deadlines, and cancellation (`/mcp`, `/mcp tools <server>`).
- `src/acp.rs` & `src/main.rs`: added newline-delimited JSON-RPC 2.0 ACP server (`initialize`, `session/new`, `session/prompt`, `session/cancel`) behind `--acp`.
- `src/process.rs`: added `ProcessPolicy` (`max_memory_mb`, `max_cpu_seconds`) enforced via Windows Job Object limits and Unix `setrlimit`, plus `BackgroundJobs` (`start`, `list`, `poll`, `kill`, teardown on drop) wired to `/bg`, `/jobs`, `/job <id>`, `/kill <id>`.
- `src/config.rs` & `src/tools.rs`: added `[process_policy]`, `[hooks]` (`pre_edit`, `post_edit`, `pre_command`), `[mcp.<name>]`, and `[bindings]` config sections; derived `Serialize` on `Mode`; wired hooks and process policy into `Dispatcher`.
- `src/store.rs`: added `crash_injection_recovers_mixed_three_file_transaction` testing create + modify + delete recovery across reopen.
- `src/tui.rs`: added `Event::Tasks` & `Event::Bindings`, configurable `Ctrl+<key>` bindings, integrated task pane (`Ctrl+T` / `/tasks pane`), upgraded session browser (`★` pinned, `[archived]`, preview snippet, `p`/`a`/`f`/`d`/`/` keys), queued-action commands (`/queue`, `/queue clear`, `/queue drop <n>`), lightweight syntax highlighting for fenced code blocks, and direct `/output <id>` / `/diff <id>` hints on tool cards.
- `scripts/package-release.ps1`: packages Windows zip and Linux musl tarballs with `SHA256SUMS.txt`.

### Verification Gates

| Command | Result |
| --- | --- |
| `cargo fmt --all -- --check` | Pass |
| `cargo clippy --locked --all-targets -- -D warnings` | Pass |
| `cargo test --locked` | Pass (42 unit tests, 2 `mock_agent` integration tests; `benchmarks` and `language_server` ignored by default, `terminal` has 0 Windows tests) |
| `cargo test --locked --test language_server -- --ignored --nocapture` | Pass (1 test: `real_rust_analyzer_renames_across_files`, 1.26 s) |
| `cargo build --release --locked` | Pass |
| `powershell -ExecutionPolicy Bypass -File .\scripts\build-musl.ps1` | Pass with Zig 0.17.1 and `rust-lld` (`x86_64-unknown-linux-musl` & `aarch64-unknown-linux-musl`, 1 m 10 s) |
| `powershell -ExecutionPolicy Bypass -File .\scripts\package-release.ps1` | Pass (3 archives + `target/dist/SHA256SUMS.txt`) |

### Packaged Artifacts (`target/dist/`)

| File | Bytes | SHA-256 |
| --- | --- | --- |
| `zyra-0.1.0-windows-x86_64.zip` | 5,492,153 | `af5bfa9d55cfb31ed9e5e2789a8fded4df1d71c57ba001910fc315684dfd83a6` |
| `zyra-0.1.0-linux-x86_64-musl.tar.gz` | 5,680,952 | `11dda0486d6551a3419df8a08859cc684e23442c75d5f07243ef5c1824a2d8d0` |
| `zyra-0.1.0-linux-aarch64-musl.tar.gz` | 5,290,276 | `d3f2a96e62232d489afce2bec4e1a19ba90ca26b797ec957215a2cc8b3b42a98` |

## 2026-12-29 — Smart Paste & Collapsed Paste System

### Changes

- `src/paste.rs`: added structured `SegmentedBuffer` (`Text`, `Paste`, `FileRef`, `ImageRef` segments), `PasteSegment` with unique ID/UID, `ContentSource` (`Arc<str>` in-memory or disk-backed spill file past `disk_spill_threshold_mb`), line/char/byte/token counts, timestamp, heuristic language detection, BLAKE3 fingerprint, virtualized `read_line_range` preview reading, `PasteAccumulator` coalescing fragmented bracketed pastes over SSH/tmux/Termux/mobile, `strip_terminal_escapes`, `slice_lines`, `osc52_copy_sequence`, and JSON draft serialization/restoration.
- `src/config.rs` & `config.example.toml`: added `[tui.paste]` (`enabled`, `auto_collapse`, `min_lines`, `min_characters`, `show_line_count`, `show_size`, `show_tokens`, `syntax_highlighting`, `persist_history`, `disk_spill_threshold_mb`).
- `src/wire.rs`, `src/store.rs` & `src/agent.rs`: added optional `Message::display` (collapsed in history, never sent to providers), SQLite `user_version = 3` `pastes` table (copied on fork, cleaned on delete, updated via `update_paste`), `Request::PromptWithPaste` expanding exact original content to the model, and `/paste [list|preview <id>|edit <id>|expand|collapse|clear|settings]`.
- `src/tui.rs`: replaced plain `Editor` with `SegmentedBuffer` composer rendering soft-violet/light-purple inline paste pills (compact `[#1 +128L]` on narrow `<44`-col mobile terminals), atomic Left/Right navigation, Backspace/Delete whole-placeholder removal, Ctrl+Z/Ctrl+Y undo/redo, Enter preview modal (virtualized line numbers, lazy syntax highlighting on visible lines, scrolling, `e` inline edit + Ctrl+S save, `c` OSC 52 copy, Esc close), Ctrl+O toggle expansion on focused paste, 4-option large-paste modal (`Send full content`, `Attach as local text reference`, `Select line ranges`, `Cancel`), and status-bar token estimate / context warning.

### Verification Gates

| Command | Result |
| --- | --- |
| `cargo fmt --all -- --check` | Pass |
| `cargo clippy --locked --all-targets -- -D warnings` | Pass |
| `cargo test --locked` | Pass (54 unit tests, 2 `mock_agent` integration tests; `benchmarks` and `language_server` ignored by default, `terminal` has 0 Windows tests) |
| `cargo test --locked --test language_server -- --ignored --nocapture` | Pass (1 test: `real_rust_analyzer_renames_across_files`, 4.56 s) |
| `cargo build --release --locked` | Pass |
| `powershell -ExecutionPolicy Bypass -File .\scripts\build-musl.ps1` | Pass with Zig 0.17.1 and `rust-lld` (`x86_64` & `aarch64` Linux musl, 1 m 00 s) |
| `powershell -ExecutionPolicy Bypass -File .\scripts\package-release.ps1` | Pass (`SHA256SUMS.txt` updated: Windows `4aca9940…6365`, Linux x86-64 musl `3ac08b6d…164c`, Linux ARM64 musl `47aefc5d…e32a7`) |

## 2026-12-29 — Windows ConPTY / Non-Bracketed Burst Paste Fix

### Root Cause

On Windows ConPTY / non-bracketed terminals, multiline pastes can arrive as rapid `KeyEvent` bursts containing `KeyCode::Enter` rather than `Event::Paste`. Reading one event per loop iteration caused the first pasted newline to submit the prompt immediately.

### Changes

- `src/tui.rs`: drained immediately ready terminal events into a batch (`handle_batch`), added `pasteable_key` filtering out `KeyEventKind::Release` and Ctrl/Alt chords, added a 15 ms lookahead on lone `Enter` presses in normal composer mode to detect trailing paste bytes, routed burst pastes (`>= 2` pasteable keys, `Event::Paste`, or active accumulator) into `PasteAccumulator` as a single collapsed `PasteSegment` without auto-submitting, and added unit tests for non-bracketed multiline key bursts and Windows `Press`+`Release` `Enter`.
- `tests/mock_agent.rs`: explicitly called `connection.set_nonblocking(false)` on accepted sockets so Windows doesn't propagate listener non-blocking mode and flake with `WouldBlock`.

### Verification Gates

| Command | Result |
| --- | --- |
| `cargo fmt --all -- --check` | Pass |
| `cargo clippy --locked --all-targets -- -D warnings` | Pass |
| `cargo test --locked` | Pass (56 unit tests, 2 `mock_agent` integration tests in 0.59 s) |
| `cargo build --release --locked` | Pass (`target/release/zyra.exe`, 21,150,208 bytes, rebuilt 2026-12-29 03:24:43) |
| `powershell -ExecutionPolicy Bypass -File .\scripts\build-musl.ps1` | Pass (`x86_64` & `aarch64` Linux musl) |
| `powershell -ExecutionPolicy Bypass -File .\scripts\package-release.ps1` | Pass (`SHA256SUMS.txt`: Windows `389ca652…d2ad`, Linux x86-64 musl `3d52085a…b974`, Linux ARM64 musl `43b45a2f…3c81`) |

## 2026-12-29 — Modern Composer, Animated Working Indicator, Inline Tool Cards, and Markdown

### Changes

- `src/tui.rs`:
  - Fixed Windows Terminal truecolor detection (`WT_SESSION` / `TERM_PROGRAM`) and high-contrast ANSI fallback (`DarkGray` bg + `LightMagenta` fg, `White`/`Black` on focus) so paste pills never render magenta-on-magenta.
  - Redesigned the composer into a Claude Code / Codex style: subtle top/bottom hairline rules (`Borders::TOP | Borders::BOTTOM`), bright violet `› ` prompt gutter with hanging indent, placeholder hint when empty, padded paste pills with automatic gap from adjacent text, and right-aligned shortcut hints in the footer.
  - Added an animated activity bar right above the composer while busy (Braille spinner, animated dots / active tool status, live elapsed timer, `esc to interrupt` hint, ~90 ms refresh only while busy).
  - Replaced redundant `Zyra\nedit` + `Tool` bubbles with compact inline tool cards (`● edit` / `└ Checkpoint …`, hiding empty tool-only assistant headers unless expanded with `Ctrl+O`), styled user prompts with `› `, and rendered inline `` `code` `` and `**bold**` Markdown in assistant messages (including streaming output).
  - Added `renders_animated_working_indicator_above_composer` test and updated `draws_after_resize_to_forty_columns`.

### Verification Gates

| Command | Result |
| --- | --- |
| `cargo fmt --all -- --check` | Pass |
| `cargo clippy --locked --all-targets -- -D warnings` | Pass |
| `cargo test --locked` | Pass (57 unit tests, 2 `mock_agent` integration tests in 5.49 s) |
| `cargo build --release --locked` | Pass (`target/release/zyra.exe`, 21,155,328 bytes, rebuilt 2026-12-29 03:33:26 after closing PID 26444) |
| `powershell -ExecutionPolicy Bypass -File .\scripts\build-musl.ps1` | Pass with Zig 0.17.1 and `rust-lld` (`x86_64` & `aarch64` Linux musl, 1 m 03 s) |
| `powershell -ExecutionPolicy Bypass -File .\scripts\package-release.ps1` | Pass (`SHA256SUMS.txt`: Windows `5d669a34…aeb7`, Linux x86-64 musl `c3813921…c92f`, Linux ARM64 musl `159fb8a2…4146`) |

## 2026-12-29 — Blue Theme, Grey Composer Border, and Interactive Pickers

### Changes

- `src/tui.rs`:
  - Switched main accent theme color to Blue (`Rgb(96, 165, 250)` truecolor / `Indexed(75)` 256-color / `LightBlue` ANSI) with matching dark-blue/light-blue paste pills.
  - Set composer box border to calm neutral Grey (`Rgb(108, 112, 122)` truecolor / `Indexed(244)` 256-color / `Gray` ANSI) in both idle and busy states.
  - Added interactive TUI picker modals for `/model` & `/models` (`Select model & thinking`: `↑↓` model, `←→`/`Tab` thinking level, `Enter` apply, `Esc` close), `/thinking` & `/reasoning` (`Thinking level`), and `/mode` (`Permission mode`), plus `think:<level>` status indicator when non-default.
  - Added `model_and_thinking_picker_renders_and_cycles` unit test.
- `src/agent.rs`: added `ModelInfo`, `Event::Models`, `Event::Thinking`, session `thinking` override wired into live `model.reasoning` requests, updated `/model`/`/models`, and added `/thinking` & `/reasoning` slash commands.

### Verification Gates

| Command | Result |
| --- | --- |
| `cargo fmt --all -- --check` | Pass |
| `cargo clippy --locked --all-targets -- -D warnings` | Pass |
| `cargo test --locked` | Pass (58 unit tests, 2 `mock_agent` integration tests in 3.91 s) |
| `cargo build --release --locked` | Pass (29.16 s) |

## 2026-12-29 — `--yolo` Flag and `Mode::Yolo`

### Changes

- `src/config.rs`, `src/subagent.rs`: added `Mode::Yolo` (`yolo`, rank 4 so subagents remain bounded by parent mode).
- `src/main.rs`, `src/agent.rs`: added `--yolo` CLI flag, `Launch::yolo`, `/yolo` slash command, and `/mode yolo` support.
- `src/tools.rs`: bypassed edit, delete, command, pipeline, and background-command approval prompts in `Mode::Yolo` while keeping full-revision validation, protected-path checks, hard-link/symlink guards, process-policy denied-program checks, and checkpoint journaling intact.
- `src/tui.rs`: added `yolo` to `/mode` picker and `Shift+Tab` cycle, highlighting `YOLO` in amber in the status bar.

### Verification Gates

| Command | Result |
| --- | --- |
| `cargo fmt --all -- --check` | Pass |
| `cargo clippy --locked --all-targets -- -D warnings` | Pass |
| `cargo test --locked` | Pass (58 unit tests, 2 `mock_agent` integration tests in 4.39 s) |
| `cargo build --release --locked` | Pass (31.14 s) |

## 2026-12-29 — Per-Mode Colors, Working Folder Indicator, and README Refresh

### Changes

- `src/tui.rs`: added distinct colors per permission mode across composer borders, leading `› ` gutter, `/mode` picker, and footer badge (`Plan` = orange, `Ask` = grey, `Edit` = green, `Auto` = blue, `YOLO` = red); left-truncated full working-folder path indicator (`~/…`) plus branch badge (`⎇ <branch>`) in the top header; replaced a user-specific model name in `model_and_thinking_picker_renders_and_cycles` with a generic mock placeholder.
- `src/agent.rs`: added `display_workspace_path` (strips Windows `\\?\`, normalizes separators, abbreviates `$HOME`/`$USERPROFILE` to `~`).
- `README.md`: updated feature overview, mode colors, Smart Paste, interactive pickers, `--yolo`, CLI flags, slash commands, and step-by-step Build & Install guides (Windows, Linux/Rocky/macOS, musl cross-compile, release packaging).

## 2026-12-29 — `Ctrl+C` Clear, `Esc` Interrupt, `/session` Alias, and Exit Summary

### Changes

- `src/tui.rs`: `Ctrl+C` clears non-empty composer text with `Ctrl+Z` undo (interrupts/exits on empty); `Esc` interrupts active turn and clears follow-up queue; footer advertises `/resume`; `tui::run` returns `ExitSummary { session_id, input_tokens, output_tokens }`; added `ctrl_c_clears_chatbox_and_esc_interrupts_busy_turn` test.
- `src/agent.rs`: added `/session` alias and `Event::Usage { input, output }` emitted on provider usage.
- `src/main.rs`: added `zyra resume --session-id <ID>` subcommand (keeping `--resume` compatible) and printed the exit summary (`zyra`, `tokens in: ... · out: ...`, `zyra resume --session-id <id>`) after leaving interactive mode.

## 2026-12-29 — Parallel Batch Tools, Context Meter, Auto-Compact Notice, Scrollbar, and Windows Tool Hints

### Changes

- `src/agent.rs`, `src/tools.rs`: executed consecutive read-only tool calls (`explore`, `search`, `read`) in parallel via `std::thread::scope` after sequential store claims (preserving paired tool results in exact call order); exposed `tools::readonly`; added `Event::Context { used, window, reserve, compacted }` and auto-compact local notification (`Auto-compacted older context · ~X → ~Y tokens`); included runtime OS in system prompt recommending native file tools over `ls`/`cat`/`grep`/`find`.
- `src/process.rs`: added Windows hint when `ls`/`cat`/`grep`/`find`/`head`/`tail`/`pwd`/`wc` is missing on `PATH`.
- `src/tui.rs`: enabled mouse wheel capture (`EnableMouseCapture`/`DisableMouseCapture`) for 3-line wheel scroll, added `Shift+Up/Down`, `Ctrl+Up/Down`, `Ctrl+Home/End`, exact `max_scroll` clamping, right-edge vertical scrollbar (`│`/`┃` or `|`/`#`), `↑N` scrolled indicator, and live `<used>/<max> (<pct>%)` context meter (amber at ≥75%, red at ≥90%). Added `context_meter_and_scrollbar_render_and_scroll` test.

### Verification Gates

| Command | Result |
| --- | --- |
| `cargo fmt --all -- --check` | Pass |
| `cargo clippy --locked --all-targets -- -D warnings` | Pass |
| `cargo test --locked` | Pass (60 unit tests, 2 `mock_agent` integration tests in 4.23 s) |
| `cargo build --release --locked` | Pass (28.49 s) |

## 2026-12-29 — Live `/models` Fetching and Interactive `/config` Modal

### Changes

- `src/provider.rs`: added `Backend::models_url`, `Backend::fetch_models` (GET `/models` with auth headers, timeouts, and 2 MiB cap), and `parse_models_response` supporting `data`, `models`, and plain array formats (with unit test).
- `src/config.rs`: derived `Serialize` on config structs, added atomic `Config::save`, `valid_env_name`, `load_user_env`, and `save_user_env_key` storing API keys privately in sibling `credentials.env` (mode `0600` on Unix) so `config.toml` stays credential-free (with unit test).
- `src/agent.rs`: loaded `credentials.env` on startup, added live `/models` fetching (plus `/model fetch`) auto-registering selected live models in-memory, added `ConfigForm`, `Request::SaveConfig`, `Event::ConfigModal`, and `/config [show|url|model|type]`.
- `src/tui.rs`: added `PickerModal::Config` (`↑↓`/`Tab` fields, `←→` provider type, masked API key input, `Enter`/`Ctrl+S` save, `Esc` cancel) and `f` shortcut inside the model picker to fetch live models.

### Verification Gates

| Command | Result |
| --- | --- |
| `cargo fmt --all -- --check` | Pass |
| `cargo clippy --locked --all-targets -- -D warnings` | Pass |
| `cargo test --locked` | Pass (62 unit tests, 2 `mock_agent` integration tests in 5.47 s) |
| `cargo build --release --locked` | Pass (33.57 s) |

## 2026-12-29 — Auto Session Title Generation

### Changes

- `src/agent.rs`: added `generate_title` (strips filler phrases, markdown fences, and paste placeholders; trims cleanly on word/UTF-8 boundaries up to 48 Unicode characters; capitalizes first char; supports Thai/Unicode; falls back to `"New session"`), wired into first prompt naming and `/rename auto`, with unit test `generates_clean_session_titles`.

### Verification Gates

| Command | Result |
| --- | --- |
| `cargo fmt --all -- --check` | Pass |
| `cargo clippy --locked --all-targets -- -D warnings` | Pass |
| `cargo test --locked` | Pass (63 unit tests, 2 `mock_agent` integration tests in 4.81 s) |
| `cargo build --release --locked` | Pass (30.74 s) |

## 2026-12-29 — Per-Model Context Window & Max Output in `/config`

### Changes

- `src/agent.rs`, `src/tui.rs`, `README.md`: added `context_window` and `max_output_tokens` fields to the `/config` modal (numeric-only input, validated `context_window >= 512`, `64 <= max_output_tokens < context_window`), added `/config context <n>` and `/config max-output <n>`, and emitted live `Event::PasteSettings` + `Event::Context` updates on save.

### Verification Gates

| Command | Result |
| --- | --- |
| `cargo fmt --all -- --check` | Pass |
| `cargo clippy --locked --all-targets -- -D warnings` | Pass |
| `cargo test --locked` | Pass (63 unit tests, 2 `mock_agent` integration tests in 6.10 s) |
| `cargo build --release --locked` | Pass (47.31 s) |


## Windows releases, skills, MCP, and Hashline edit review

- Version tags build a Windows x64 ZIP and SHA-256 manifest. Pull requests that change the release workflow or packaging script run the Windows packaging job for validation.
- The TUI can run installed Markdown skills with `/skill run` and expose configured stdio MCP tools to the model with the existing permission modes and tool-call ledger.
- Edit cards and approval prompts show file paths and signed Hashline rows. The session pane shows tasks, token usage, and the latest edited file.
- Checkpoint restoration applies the exact stored Unix mode after the portable read-only setting, so restoring a deleted executable preserves its original write permissions.

### Verification

- Debian 13 x86-64 with Rust 1.101.0. `cargo fmt --all -- --check`, `cargo clippy --locked --all-targets -- -D warnings`, and `cargo test --locked` passed (68 unit tests, 3 mock-agent tests, and 1 pseudo-terminal test).
- A local mock provider and stdio MCP server verified tool discovery, connection reuse, an approved tool call, and prevention of process launches in Plan mode and after an Ask denial.
- Actionlint passed. A local release-script fixture exercised creation, upload to an existing release, and rejection of missing or corrupt assets.
- The opt-in Rust Analyzer test and release-mode benchmarks were not run.

## Mobile terminal polish, web search, and agent questions

- Compact edit cards give the file path and operation the heading, keep signed Hashline rows visible, and show checkpoint commands when expanded. The footer chooses complete fields and shortcuts based on the terminal width.
- Opt-in Brave web search returns source titles, URLs, and snippets. Interactive questions pause the tool call until the user submits or skips the answer in a dedicated input box that preserves the main draft.
- The pseudo-terminal test supplies a mutable null pointer for the optional termios argument to match the macOS `openpty` signature.

### Verification

- Debian 13 x86-64 with Rust 1.101.0. Formatting, Clippy, and the standard test suite passed (71 unit tests, 3 mock-agent tests, and 1 pseudo-terminal test).
- Checked edit cards, question input, and footer layouts with Ratatui's test backend at mobile and desktop widths. A local HTTP fixture verified web query encoding, API-key header handling, and source filtering. A mock provider verified that answering a question resumes the same tool exchange. Live Brave searches were not run.
- The earlier Windows x64 release workflow passed its executable smoke test and uploaded a ZIP and checksum during the pull request run. The publish job is exercised on version tags.

## Compact terminal tool summaries and activity

- Explore and search cards show the query or file filter. Explore also reports scanned files and returned paths. Execute and verify cards show the command and its exit status and duration, with the archived output command available in expanded details.
- The composer border shows temporary model activity and concrete public progress updates. Each update replaces the previous line, and updates stay outside the chat history. The current tool provides an activity label when the model sends no update.

Verified on Debian 13 x86-64 with Rust 1.101.0. Formatting, Clippy, and the standard suite passed (73 unit tests, 3 mock-agent tests, and 1 pseudo-terminal test). Separate 58-column pseudo-terminal smoke tests with a local mock provider verified that streamed updates replace each other in the composer, stay out of chat, and leave completed explore and execute cards visible. The opt-in benchmarks and real language-server test were not run.

## Keep the latest user request active

- Provider requests mark the latest user message as the current request, including requests sent after tool calls and when resuming a session.
- Compaction sends earlier requests alongside their outcomes as reference history. The digest stays out of the system message and fits in the context left after the active turn.
- Compacted tool responses retain clarifying questions and answers.

Verified on Debian 13 x86-64 with Rust 1.101.0. Formatting, Clippy, and the standard test suite passed (72 unit tests, 3 mock-agent tests, and 1 pseudo-terminal test). The CLI integration test completes a file edit and then starts a different file task in the same saved session. Context tests cover compacted history, current tool pairing, and long question answers. The opt-in benchmark and language-server test were not run.

## Persistent manual and automatic context compaction

- `/compact` saves a context checkpoint immediately. Automatic compaction uses the configured context threshold, and later requests and resumed sessions reuse the saved boundary and tool-output reductions. The SQLite transcript remains available in full.
- `/compact preview` shows the estimated change without saving a checkpoint. Manual and automatic compaction show a temporary composer status and estimated token counts.
- Compaction keeps the newest user request, paired tool exchanges, and explicit answers to clarifying questions.

Verified on Debian 13 x86-64 with Rust 1.101.0. Formatting, Clippy, and all standard tests passed (77 unit tests, 3 mock-agent tests, and 1 pseudo-terminal test). Two 58-column pseudo-terminal smoke tests with a local mock provider verified automatic and manual compaction, the transient status, a read-only preview, and reuse after resuming with automatic compaction disabled. The opt-in benchmarks and real language-server test were not run.

## Flat terminal activity indicator

- Three animated dots accompany the latest public update above the composer. The activity row is borderless, strips redundant Thinking prefixes, and clears when the turn ends.
- Finishing a streamed answer no longer replays the previous progress update. Compaction uses the same activity row.

Verified on Debian 13 x86-64 with Rust 1.101.0. Formatting, Clippy, and standard tests passed (77 unit tests, 3 mock-agent tests, and 1 pseudo-terminal test). A separate 58-column pseudo-terminal run verified the animated dots, removal of Thinking prefixes, and replacement of streamed updates with a local mock provider. Opt-in benchmarks and the real language-server test were not run.

## Clear terminal on interactive startup

Zyra clears the visible terminal and positions the cursor at the top left before entering the alternate screen. It also clears the alternate screen before the first frame.

Verified on Debian 13 x86-64 with Rust 1.101.0. Formatting, Clippy, and the standard suite passed (77 unit tests, 3 mock-agent tests, and 1 pseudo-terminal test). The pseudo-terminal test seeds previous shell output and checks the order of startup clears, resize handling, and terminal restoration. Opt-in benchmarks and the real language-server test were not run.

## Terminal header and rotating activity arc

- A thin top edge frames the header. The workspace and branch fit the terminal width, with the branch right-aligned in wider layouts.
- The borderless working status uses a rotating arc with an ASCII fallback. Completed and streamed replies place the assistant marker next to the first visible line.

Verified on Debian 13 x86-64 with Rust 1.101.0. Formatting, Clippy, and standard tests passed (78 unit tests, 3 mock-agent tests, and 1 pseudo-terminal test). Separate 42-column and 100-column pseudo-terminal runs verified the top edge, rotating arc, and reply alignment using a local mock provider. Opt-in benchmarks and the real language-server test were not run.

## One-line installation from prebuilt releases

- Added a Bash installer for Linux x86-64 and ARM64 and a PowerShell installer for Windows x64. They resolve the latest release, verify its checksum, and install the executable to a per-user location without invoking Cargo.
- Version tags build and smoke-test all three release packages and publish one SHA-256 manifest. The README documents both one-line commands and platform coverage.

Verified on Debian 13 x86-64 with Rust 1.101.0. Formatting, Clippy, and standard tests passed (78 unit tests, 3 mock-agent tests, and 1 pseudo-terminal test). Actionlint and Bash syntax checks passed. Local Bash fixtures covered both supported architectures, upgrades, checksum rejection and cleanup. PowerShell 7.5.4 on Linux with mocked release downloads covered Windows archive extraction, upgrades, checksum rejection and process PATH. Opt-in benchmarks and real language-server tests were not run.

The published `v0.1.0` workflow built and smoke-tested all three targets. After publication, the README's Bash command installed and ran Linux x86-64 Zyra, and the PowerShell command downloaded, verified, and installed the Windows x64 executable using PowerShell on Linux. The published Linux ARM64 checksum and ELF machine type also matched.

## Zyra 0.2.5 workspace memory, updates, and startup animation

- Starting a session in a workspace can save a bounded local digest of recent requests and outcomes from the same workspace. The snapshot stays with its session, and `/new --clean` starts without it.
- The interactive terminal checks for a newer stable GitHub release in the background. Manual and opt-in automatic updates verify the platform archive against the published SHA-256 manifest before replacing the executable.
- The interactive startup draws a short animated Z and can be dismissed by input.

Verified on Debian 13 x86-64 with Rust 1.101.0. Formatting, Clippy, and standard tests passed (82 unit tests, 3 mock-agent tests, and 1 pseudo-terminal test). The mock provider verified the `/new` and `/new --clean` requests. Unit tests verified workspace isolation, reopening and forking memory, update version ordering and checksum validation, archive extraction, and startup animation frames. Opt-in benchmarks and the real language-server test were not run.


## 2026-12-29 — First-Time Setup, File/Image Attachments, `@` File Picker, and Background Task Notifications

### Changes

- `src/config.rs`, `src/provider.rs`, `src/agent.rs`, `src/tui.rs`:
  - Added `needs_first_setup` (triggers on first interactive launch when `config.toml` does not exist and `OPENAI_API_KEY`/`OPENAI_BASE_URL` are unset) and `/setup` command.
  - Added `Backend::fetch_models_with_key` to fetch `/models` with a transient API key and fast timeouts without writing credentials or mutating env vars.
  - Added `PickerModal::Setup` (`SetupState` / `draw_setup`) with provider cycling, URL and masked API key paste support, live `/models` fetch with spinner, scrollable/filterable fetched model selection, private `credentials.env` saving (and keyless local endpoint support), inline errors, and `Esc` to skip.
- `src/wire.rs`, `src/provider.rs`, `src/paste.rs`, `src/agent.rs`, `src/tui.rs`:
  - Added `Attachment` and pure-Rust `base64_encode`, plus multimodal image payload serialization for `OpenaiCompatible`, `OpenaiResponses`, and `Anthropic`.
  - Added `SegmentedBuffer` attachment and `@`-token helpers (`attachments`, `has_attachments`, `at_query_before_cursor`, `replace_at_token_with_text`, `replace_at_token_with_atom`).
  - Added `Request::ListDir`, `Event::FileList`, `Event::Attach`, `/attach`, `/image`, magic-byte/extension image detection, secret-redacted text file inlining, and the `@` folder/file picker popup (runs off the terminal thread, drills into folders, tags images, inserts collapsed pills).
- `src/process.rs`, `src/tools.rs`, `src/agent.rs`, `src/tui.rs`:
  - Extended `execute`/`verify` `timeout_ms` up to 3,600,000 ms (1 h) and added `execute` `background=true` returning a `task_id` + `timeout_ms`.
  - Added `JobDone` and `BackgroundJobs::start_notified` (32-job cap with finished-job eviction), compact `task` tool (`list`/`status`/`kill`), and `/bg --timeout <ms|Ns|Nm> <program> [args...]`.
  - Wired `job_done_rx` polling into `Worker::listen` in interactive mode so finished background tasks archive output, update status, and wake the agent with a paired notification turn (`Event::JobStartedTurn`).

### Verification Gates (Windows x86-64 MSVC)

| Command | Result |
| --- | --- |
| `cargo fmt --all -- --check` | Pass |
| `cargo clippy --locked --all-targets -- -D warnings` | Pass |
| `cargo test --locked` | Pass (86 unit tests, 3 `mock_agent` integration tests; `benchmarks` and `language_server` ignored by default, `terminal` has 0 Windows tests) |

New tests verified: `tui::tests::first_setup_modal_pastes_fetches_selects_and_saves`, `agent::tests::first_setup_fetches_models_and_saves_cleanly`, `provider::tests::encodes_image_attachments_for_all_provider_kinds`, `agent::tests::attachments_and_at_directory_listing_work`, `tui::tests::at_file_picker_drills_into_dir_and_attaches_files`, and `process::tests::background_job_notifies_completion_with_timeout`.

### Not Run

- Unix PTY smoke test (`tests/terminal.rs`), `tests/language_server.rs`, and release-mode benchmarks were not run.
- Live external provider calls were not run (local mock HTTP server used for `/models` fetch tests).

## 2026-12-29 — Multi-Provider Web Search (Brave, SearXNG, DuckDuckGo) & CI Matrix Update

### Changes

- `.github/workflows/ci.yml`: removed `macos-latest` from the CI matrix (remaining: `windows-latest`, `ubuntu-latest`).
- `src/config.rs`, `config.example.toml`: added `WebSearchProvider` (`brave`, `searxng`, `duckduckgo`, defaulting to `brave`), optional `base_url`, and optional `api_key_env` (backward compatible with existing Brave configs).
- `src/provider.rs`: shared `fetch_search_body` and `safe_search_result`, added `search_searxng` (JSON `/search?q=...&format=json`, optional Bearer token) and `search_duckduckgo` (HTML fetch, `uddg` redirect unwrapping, HTML entity decoding, and immediate error reporting if a bot challenge is returned instead of bypassing).

### Verification Gates (Windows x86-64 MSVC)

| Command | Result |
| --- | --- |
| `cargo fmt --all -- --check` | Pass |
| `cargo clippy --locked --all-targets -- -D warnings` | Pass |
| `cargo test --locked` | Pass (88 unit tests, 3 `mock_agent` integration tests; `benchmarks` and `language_server` ignored by default, `terminal` has 0 Windows tests) |

New tests verified: `provider::tests::searxng_search_fetches_json_and_filters_unsafe_urls` and `provider::tests::duckduckgo_search_parses_html_and_reports_challenge` (using local `127.0.0.1` mock HTTP servers).

### Not Run

- Live external SearXNG/DuckDuckGo/Brave searches, Unix PTY smoke test (`tests/terminal.rs`), `tests/language_server.rs`, and release-mode benchmarks were not run.

## 2026-12-29 — Extended Release Benchmarks & Static Website (`docs/` / `gh-pages`)

### Changes

- `tests/benchmarks.rs`: added ignored release benchmark `extended_operations` covering Tree-sitter AST symbol indexing, unified patch application, Smart Paste 10k-line collapse/preview/expand, incremental repo indexing (cold vs warm reuse on 500 files), SQLite checkpoint edit/undo/redo cycle, Base64 image encoding throughput, native 2-stage pipeline, and parallel hit search.
- `docs/`: added static GitHub Pages website and searchable docs hub (`index.html`, `docs.html`, `styles.css`, `app.js`, `.nojekyll`).

### Release Benchmark Results (Windows x86-64 MSVC)

Command: `cargo test --release --locked --test benchmarks -- --ignored --nocapture`

Conditions: single invocation on local Windows temp directories, uncontrolled OS filesystem cache, `rustc 1.100.0`.

| Benchmark | Result |
| --- | --- |
| First `--version` process | 15.66 ms |
| Warm `--version` mean (20 launches) | 14.88 ms |
| Workspace traversal (1,000 files) | 5.41 ms |
| Native full-workspace search (miss) | 144.22 MiB/s |
| Native hit search (limit 50 over 1,000 files) | 5.61 ms (674.53 MiB/s scanned cap) |
| In-memory Hashline edit mean (3,000 iters) | 11.35 µs |
| Unified patch apply mean (1,000 iters) | 10.20 µs |
| Tree-sitter AST symbol index (128 fns) | 2.62 ms (2618.31 µs) |
| Smart Paste 10k lines (collapse / 40L preview / expand) | 0.44 ms / 67.60 µs / 0.07 ms |
| Incremental repo index (500 files, cold / warm reuse) | 93.18 ms / 29.55 ms |
| Checkpoint journal cycle (edit / undo / redo) | 6.52 ms / 16.55 ms / 6.50 ms |
| Base64 image encoding (1 MiB × 20) | 443.26 MiB/s |
| SQLite restoration (300 messages) | 3.55 ms |
| Compression (360,031 raw bytes → 111 bytes) | 2.84 ms |
| Native 2-stage pipeline (`git \| git`) | 77.64 ms |
| Structured process capture (`git --version`) | 80.64 ms |

## 2026-12-29 — Persistent Goal & Todo Checklist Box

### Changes

- `src/store.rs`: bumped SQLite schema from `user_version = 3` to `4`, adding `goal TEXT NOT NULL DEFAULT ''` (migrated safely via `PRAGMA table_info(sessions)`), copied `goal` on `fork()`, and added `goal()` / `set_goal()`.
- `src/tools.rs`: added compact `todo` tool (`goal` and `todos: [{title, status}]` with `pending|in_progress|done|skipped`, 50-item cap, ledger-recorded as a side effect) keeping `done` in sync for backward compatibility.
- `src/agent.rs`: added `Event::Goal(String)`, live post-tool UI sync after `todo` calls, `/goal [clear|<objective>]`, `/todo` (and enhanced `/tasks`) supporting `list|add|start|done|undo|rm|clear|box`, and guidance in `SYSTEM`.
- `src/tui.rs`: added `todo_box` (enabled automatically whenever a goal or todo exists, toggleable via `/todo box` or `/goal box`), `draw_todo_box` right above the composer/activity line with live progress bar (`███░░░ 1/3 (33%)`) and colored status badges (`[✓]`, `[●]`, `[−]`, `[ ]`), compact 1-line narrow layout (`<52` cols), and upgraded `Session (Ctrl+T)` side pane to display `Goal`, progress bar, and todo statuses.

### Verification Gates (Windows x86-64 MSVC)

| Command | Result |
| --- | --- |
| `cargo fmt --all -- --check` | Pass |
| `cargo clippy --locked --all-targets -- -D warnings` | Pass |
| `cargo test --locked` | Pass (89 unit tests, 3 `mock_agent` integration tests; `benchmarks` and `language_server` ignored by default, `terminal` has 0 Windows tests) |

New/expanded tests verified: `store::tests::migrates_v1_database_and_supports_pin_archive_fork_tasks_delete` (added `goal` + `fork` checks) and `tui::tests::goal_and_todo_box_renders_progress_and_statuses`.

### Not Run

- Unix PTY smoke test (`tests/terminal.rs`), `tests/language_server.rs`, and release-mode benchmarks were not rerun for this change.

### Follow-up: AI Self-Planning Context Injection

- `src/agent.rs`, `src/tools.rs`, `src/tui.rs`: tightened `SYSTEM` and `todo` tool description so the AI self-plans a `goal` and checklist (keeping one item `in_progress`, marking items `done` as verified), injected the active `goal` + `todos` into the system message on every request via `attach_todo_state` (surviving compaction and `/resume`), and renamed the inline box title to `Agent Goal & Todo`.
- Verified on Windows x86-64 MSVC: `cargo fmt --all -- --check`, `cargo clippy --locked --all-targets -- -D warnings`, and `cargo test --locked` passed (90 unit tests, 3 `mock_agent` integration tests; added `agent::tests::attaches_ai_goal_and_todo_state_to_system_context`).

## 2026-12-29 — Autonomous `/goal` Execution Loop & Smart Subagent System

### Changes

- `src/agent.rs`, `src/tui.rs`:
  - Added `Request::Goal(String, Cancel)` and `Worker::run_goal` (bounded to 5 autonomous rounds): saves the new goal, clears the old checklist so the agent self-plans fresh todos, runs the initial goal turn, and automatically issues follow-up continuation turns whenever `pending` or `in_progress` todos remain until every item is `done`/`skipped` (or cancelled via `Esc`).
  - Routed `/goal <objective>` in TUI to `Request::Goal` while keeping `/goal`, `/goal clear`, and `/goal box` intact.
  - Compacted `SYSTEM` prompt so token budgets remain tight while covering `todo`, `background=true`, and `subagent`.
- `src/subagent.rs`, `src/tools.rs`, `src/agent.rs`:
  - Added `Role` (`research`, `review`, `verify`, `coder`) with automatic task-based role inference (`Role::infer`), role-scoped tool allowlists (no recursive `subagent` tool), read-only permission ceiling (`research`/`review` always capped at `Mode::Plan` even under parent `YOLO`), `RunRecord` history, and compact `subagent` tool schema supporting single delegation or 1–4 parallel read-only tasks (`std::thread::scope`).
  - Isolated subagent conversation histories so only compact summaries + metrics return to the parent agent; recorded claims in the session ledger before dispatch; upgraded `/subagents` to show roles, policy, and `recent_runs`.

### Verification Gates (Windows x86-64 MSVC)

| Command | Result |
| --- | --- |
| `cargo fmt --all -- --check` | Pass |
| `cargo clippy --locked --all-targets -- -D warnings` | Pass |
| `cargo test --locked` | Pass (94 unit tests, 3 `mock_agent` integration tests; `benchmarks` and `language_server` ignored by default, `terminal` has 0 Windows tests) |

New tests verified: `tui::tests::goal_command_dispatches_autonomous_goal_request`, `agent::tests::goal_loop_continues_until_all_todos_complete`, `subagent::tests::infers_roles_and_caps_readonly_permissions`, and `agent::tests::subagent_infers_role_isolates_context_and_runs_parallel_readonly` (local `127.0.0.1` mock providers).

### Not Run

- Unix PTY smoke test (`tests/terminal.rs`), `tests/language_server.rs`, and release-mode benchmarks were not rerun for this change.

## 2026-12-29 — Safe Thai Prompt Token Optimizer (`/thai`)

### Changes

- `src/thai.rs`, `src/lib.rs`: added local pure-Rust Thai prompt optimizer (`optimize`, `has_thai`, `estimate_tokens`) that strips invisible zero-width characters/BOM, collapses accidental 3+ repeated Thai chars and repeated `?`/`!`, trims non-essential polite/filler wrappers, and collapses extra spaces/blank lines while preserving fenced code blocks, inline code, URLs, and `<attached_file>` blocks untouched. Leaves English-only and politeness-only prompts unchanged.
- `src/config.rs`, `config.example.toml`: added `[context].optimize_thai_prompt` (default `true`).
- `src/agent.rs`: wired optimization into `prompt_with_attachments` (keeps the user's original prompt in `display`, sends the trimmed text to the model, and emits `Thai opt · ~X → ~Y tok (saved ~Z)` in status), plus `/thai [on|off|test <text>]`.

### Verification Gates (Windows x86-64 MSVC)

| Command | Result |
| --- | --- |
| `cargo fmt --all -- --check` | Pass |
| `cargo clippy --locked --all-targets -- -D warnings` | Pass |
| `cargo test --locked` | Pass (97 unit tests, 3 `mock_agent` integration tests; `benchmarks` and `language_server` ignored by default, `terminal` has 0 Windows tests) |

New tests verified: `thai::tests::optimizes_thai_fillers_elongation_and_zero_width_chars`, `thai::tests::preserves_code_blocks_urls_and_attached_files`, and `thai::tests::leaves_english_and_politeness_only_prompts_safe`.

## 2026-12-29 — Live Background Job Elapsed Timer & Task Card Summary

### Changes

- `src/process.rs`: added `BackgroundJobs::running_snapshots` returning `(id, label, elapsed_ms, timeout_ms)` for active jobs.
- `src/agent.rs`: added `RunningJob`, `Event::RunningJobs`, and `Worker::emit_running_jobs()` called after `execute`, `/bg`, `/kill`, and `handle_job_done`.
- `src/tui.rs`: added `format_elapsed` (`14s`, `12m 34s`, `1h 05m`), live `running_jobs` timer right above the composer even while idle (plus `bg job-1 Xm` hint while busy and `Running (N)` list inside `Session (Ctrl+T)`), and updated `tool_label` so background `execute` cards show `Background task <id> · running · timeout <dur>` instead of `Result available · Ctrl+O`.

### Verification Gates (Windows x86-64 MSVC)

| Command | Result |
| --- | --- |
| `cargo fmt --all -- --check` | Pass |
| `cargo clippy --locked --all-targets -- -D warnings` | Pass |
| `cargo test --locked` | Pass (98 unit tests, 3 `mock_agent` integration tests; `benchmarks` and `language_server` ignored by default, `terminal` has 0 Windows tests) |

New test verified: `tui::tests::running_background_job_shows_live_elapsed_minutes`.

## 2026-12-29 — Collapsible Side Tab (Folder, Model, Tokens, Diff) & Version 0.2.9

### Changes

- `Cargo.toml`, `Cargo.lock`, `docs/index.html`, `docs/docs.html`: bumped version from `0.2.5` to `0.2.9`.
- `src/tui.rs`, `src/agent.rs`:
  - Upgraded the right-side collapsible tab (adaptive width 24–44 cols, open/close via clickable `[‹ Tab]` / `[› Tab]` button on the status bar, `Ctrl+T`, `/tab`, `/session pane`, or `/tasks pane`).
  - Displays **Folder** + branch, **Model** + thinking + mode, **Tokens** (`In` / `Out` / `Total` + context usage bar), **Running** background jobs with live elapsed minutes, **Goal & Todo**, and colored **Diff** preview of edited files (scrollable via mouse wheel directly over the tab).

### Verification Gates (Windows x86-64 MSVC)

| Command | Result |
| --- | --- |
| `cargo fmt --all -- --check` | Pass |
| `cargo clippy --locked --all-targets -- -D warnings` | Pass |
| `cargo test --locked` | Pass (99 unit tests, 3 `mock_agent` integration tests; `benchmarks` and `language_server` ignored by default, `terminal` has 0 Windows tests) |

New test verified: `tui::tests::side_tab_toggles_by_click_and_shows_folder_model_tokens_diff`.

## 2026-12-29 — Prevent Task Drift Back to Earlier Requests

### Changes

- `src/agent.rs`:
  - `assemble()`: prefixes earlier user messages (`index != active`) with `[Earlier request — reference only]\n` without mutating stored archive or breaking tool call/result pairing, keeps `Current user request:\n` exclusively on the latest user message, and appends a concise `Turn priority:` instruction to `system` whenever earlier user turns exist.
  - `attach_digest()`: wraps injected compaction digests and workspace memory with `[Earlier session reference — do not execute unless asked]` ... `[End of earlier reference]` and accounts for the wrapper size in the context capacity check.
  - `attach_todo_state()`: skips injecting stale checklists once all todos are `done`/`skipped`, and explicitly instructs the model to follow `Current user request:` and replace/clear the plan via `todo` when a new task is given.

### Verification Gates (Windows x86-64 MSVC)

| Command | Result |
| --- | --- |
| `cargo fmt --all -- --check` | Pass |
| `cargo clippy --locked --all-targets -- -D warnings` | Pass |
| `cargo test --locked` | Pass (102 unit tests, 3 `mock_agent` integration tests; `benchmarks` and `language_server` ignored by default, `terminal` has 0 Windows tests) |

New tests verified: `agent::tests::skips_stale_completed_todos_in_system_context`, `agent::tests::assemble_marks_earlier_user_requests_and_keeps_latest_active`, and `agent::tests::attach_digest_fences_earlier_reference_before_active_request`.

## 2026-12-29 — Editable & Stabilized Todo List + Native File Command Guard

### Changes

- `src/store.rs`: added atomic `Store::set_plan(session, goal, tasks)` updating `goal`, `tasks`, and `updated` in one SQLite `UPDATE`.
- `src/tools.rs`:
  - Added `normalize_todo_status` and `normalize_todos` (assigns stable monotonic `id`s, repairs legacy `done`-only rows, deduplicates duplicate `id`s, drops corrupt/empty entries).
  - Upgraded the `todo` tool schema and `update_todo` with targeted `ops` (`add`, `update`, `remove`, `move`, `clear` by stable `id` or 1-based `index`), preserved matching `id`s on full `todos` replace, rejected mixed `todos`+`ops` and wrong JSON types (instead of silently ignoring them), validated everything before persisting atomically via `set_plan`, returned `index`/`skipped`/`in_progress`, and warned when multiple items are `in_progress`.
  - Enforced `process::native_tool_redirect` in `run_process` (standalone, `background=true`, single-stage pipelines, stage 0 of multi-stage pipelines, and in-place `sed -i`/`--in-place` in later stages) and updated the `execute` tool description.
- `src/process.rs`: added `native_tool_redirect` covering `sed`/`gsed`, `grep`/`egrep`/`fgrep`/`rg`/`ripgrep`, `awk`/`gawk`, `cat`/`head`/`tail`/`nl`/`less`/`more`, `find`/`fd`/`ls`/`dir`, `pwd`, and `wc`, and reused it for the Windows missing-executable hint.
- `src/agent.rs`: updated `SYSTEM` to explicitly discourage `head`/`tail`/`sed`/`awk`/`rg` and mention `todo` `ops`; switched `run_goal` to atomic `set_plan`; normalized `/todo` & `/tasks` with `edit <n> <title>`, `skip <n>`, `move <from> <to>`, and friendly `parse_todo_index` errors; exposed `(id=N)` in `attach_todo_state`; delegated `todo_status` to `tools::normalize_todo_status`.
- `src/tui.rs`: delegated `task_status` to `tools::normalize_todo_status`, showed skipped counts in the todo header, turned the border green once all items are `done` or `skipped`, and rendered `"All todos done"` on narrow terminals when all items are finished with no goal.

### Verification Gates (Windows x86-64 MSVC)

| Command | Result |
| --- | --- |
| `cargo fmt --all -- --check` | Pass |
| `cargo clippy --locked --all-targets -- -D warnings` | Pass |
| `cargo test --locked` | Pass (106 unit tests, 3 `mock_agent` integration tests; `benchmarks` and `language_server` ignored by default, `terminal` has 0 Windows tests) |

New tests verified: `process::tests::redirects_native_file_commands`, `tools::tests::todo_ops_edit_add_move_remove_clear_and_stay_atomic`, `tools::tests::normalize_todos_repairs_legacy_and_duplicate_ids`, and `tools::tests::execute_blocks_sed_grep_and_stage_zero_file_commands`.

### Not Run

- Unix PTY smoke test (`tests/terminal.rs`), `tests/language_server.rs`, release-mode benchmarks, and Linux/musl runtime checks were not run.

## 2026-12-29 — Live Thinking Preview & Minimal Todo Panel Redesign

### Changes

- `src/provider.rs`: added `Notice::Reasoning(&str)` and streamed reasoning deltas separately from `message.content` across all three provider protocols — OpenAI-compatible (`delta.reasoning_content` / `delta.reasoning`), OpenAI Responses (`response.reasoning_summary_text.delta` / `response.reasoning_text.delta`), and Anthropic (`content_block_delta` with `delta.type == "thinking_delta"`).
- `src/agent.rs`: added `Event::Reasoning(String)`, extracted `drain_redacted` so reasoning streams reuse partial-secret redaction, added `latest_thought_snippet`, and throttled live reasoning updates (~60 ms, bounded tail buffer, never persisted to chat history) in `StreamDisplay::push_reasoning`.
- `src/tui.rs`:
  - Replaced `"Waiting for model"` with `"Thinking"`, added `thinking_preview: Option<String>` rendered as `Thinking · <live thought>` (italic muted text, cleared automatically on `Event::Delta`, `Event::Reset`, `Event::Error`, `Event::Done`, and `Event::Question`).
  - Redesigned `draw_todo_box` into a minimal borderless panel: single hairline top rule (green when all items resolved), compact header with status dot + goal (or `Plan`) and right-aligned slim progress bar (`━`/`─`) + `done/total` (+ `skip` / `+hidden` only when applicable), clean single-glyph task rows (`✓`, `●`, `○`, `−`, ASCII `x`/`>`/`o`/`-`) with muted strikethrough on completed items, and a 2-row narrow layout (`<52` cols) rendered whenever `todo_height >= 2`.
  - Updated `Session (Ctrl+T)` side pane task rows to use the same clean single-glyph icons.

### Verification Gates (Windows x86-64 MSVC)

| Command | Result |
| --- | --- |
| `cargo fmt --all -- --check` | Pass |
| `cargo clippy --locked --all-targets -- -D warnings` | Pass |
| `cargo test --locked` | Pass (108 unit tests, 3 `mock_agent` integration tests; `benchmarks` and `language_server` ignored by default, `terminal` has 0 Windows tests) |

New/updated tests verified: `provider::tests::streams_reasoning_separately_from_answer_content`, `tui::tests::activity_shows_live_reasoning_preview_and_clears_on_delta`, `tui::tests::activity_uses_a_flat_line_and_replaces_progress_without_a_chat_message`, and `tui::tests::goal_and_todo_box_renders_progress_and_statuses`.

### Not Run

- Unix PTY smoke test (`tests/terminal.rs`), `tests/language_server.rs`, release-mode benchmarks, and live external reasoning-model streaming were not run (mock SSE streams used in unit tests).
