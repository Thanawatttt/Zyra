# Zyra

[![Rust](https://img.shields.io/badge/rust-%3E%3D1.88-orange?style=flat)](https://www.rust-lang.org)
[![Version](https://img.shields.io/badge/version-v0.1.0-007ec6?style=flat)](https://github.com/Thanawatttt/Zyra)
[![Build](https://img.shields.io/github/actions/workflow/status/Thanawatttt/Zyra/ci.yml?branch=main&label=build&style=flat)](https://github.com/Thanawatttt/Zyra/actions/workflows/ci.yml)
[![License](https://img.shields.io/badge/license-MIT-4c1?style=flat)](LICENSE)

Zyra is a fast, MIT-licensed native terminal coding agent written in Rust. It connects to your own LLM endpoint, searches and edits workspaces natively with revision-checked transactions, and keeps sessions, pastes, and checkpoints in local SQLite.

## Features

- **Native TUI & Worker Architecture** — Blue-accented Ratatui/Crossterm terminal UI with a dedicated background worker owning network, SQLite, LSP, and filesystem operations.
- **Smart Paste & Collapsed Paste** — Bracketed paste + Windows ConPTY/non-bracketed burst detection with fragmented chunk coalescing (SSH, tmux, Termux, mobile). Collapses multiline or large pastes into interactive inline pills (`[Pasted text #1 +128 lines]`, compact `[#1 +128L]` on narrow terminals), supports virtualized previews with line numbers, lazy syntax highlighting, inline editing, OSC 52 copy, disk spilling for multi-MB pastes, and exact expansion on model submission.
- **Interactive Pickers & Animated Activity** — `/model` (model + thinking level), `/thinking`, `/mode`, and `/resume` (pin, archive, fork, delete, search) TUI modals, animated `Working…` spinner bar with elapsed timer, inline tool cards (`● edit` / `└ Checkpoint …`), inline Markdown (`code`, **bold**), and an integrated task pane (`Ctrl+T`).
- **Color-Coded Permission Modes** — Distinct composer border and status badge color for every mode (`Shift+Tab` to cycle or `/mode`):
  - **Plan** (`orange`) — Read-only exploration; blocks edits and commands.
  - **Ask** (`grey`) — Prompts approval before edits and commands.
  - **Edit / accept-edits** (`green`) — Accepts ordinary edits; prompts for commands.
  - **Auto** (`blue`) — Accepts edits and explicitly allowlisted programs.
  - **YOLO** (`red`, `--yolo` or `/yolo`) — Auto-approves edits and commands without prompts (still enforces workspace path protections, symlink/hard-link guards, denied programs, full-revision checks, and checkpoint journaling).
- **Providers & Recovery** — `openai-compatible`, `openai-responses`, and `anthropic` adapters with streaming validation, retries, cancellation, fallback models, and a durable tool-call side-effect ledger.
- **Workspace Tools** — Parallel native search, Hashline edits, unified patches (`apply_patch`), safe anchor relocation, Tree-sitter AST reads/replacements (11 extensions), persistent LSP clients (`rust-analyzer` cross-file rename verified), incremental repository index (`/index`, `/deps`), native shell-free pipelines (`stages`), background jobs (`/bg`, `/jobs`, `/job`, `/kill`), plain + JSON compiler diagnostics, OS-enforced process limits (`[process_policy]`), hooks (`[hooks]`), reusable markdown skills (`/skills`), budgeted subagent guard (`/subagents`), stdio MCP client (`/mcp`), and stdio ACP server (`--acp`).

## How to Build & Install

### Prerequisites

- **Rust** (`>= 1.88`, Rust 2024 edition) via [rustup](https://rustup.rs)
- **Windows**: Visual Studio C++ Build Tools (MSVC toolchain)
- **Linux / Rocky Linux / macOS**: C compiler (`gcc` / `clang`) — bundled SQLite and Tree-sitter grammars compile with Cargo

### 1. Build from source (Windows)

```powershell
git clone https://github.com/Thanawatttt/Zyra.git
cd Zyra
cargo build --release --locked
.\target\release\zyra.exe --doctor
.\target\release\zyra.exe --workspace C:\path\to\project
```

Optional per-user install to `%USERPROFILE%\.local\bin`:

```powershell
powershell -ExecutionPolicy Bypass -File .\scripts\install.ps1
# Uninstall (preserves local sessions and config):
powershell -ExecutionPolicy Bypass -File .\scripts\uninstall.ps1
```

Add `$HOME\.local\bin` to your `PATH` to run `zyra` from anywhere.

### 2. Build & install on Linux / Rocky Linux / macOS

```sh
git clone https://github.com/Thanawatttt/Zyra.git
cd Zyra
sh scripts/install.sh
export PATH="$HOME/.local/bin:$PATH"
zyra --doctor
zyra --workspace /path/to/project
```

On Rocky Linux, install `gcc` first (`sudo dnf install -y gcc`). You can also pass a prebuilt binary:

```sh
sh scripts/install.sh ./zyra
```

Set `PREFIX=/custom/dir` to install elsewhere. To uninstall (preserving local data):

```sh
sh scripts/uninstall.sh
```

### 3. Cross-compile static Linux musl binaries (from Windows with Zig)

Requires `zig` on `PATH` and Rust's `rust-lld`:

```powershell
powershell -ExecutionPolicy Bypass -File .\scripts\build-musl.ps1
```

Produces:
- `target\x86_64-unknown-linux-musl\release\zyra`
- `target\aarch64-unknown-linux-musl\release\zyra`

Or on Linux:

```sh
rustup target add x86_64-unknown-linux-musl
cargo build --release --locked --target x86_64-unknown-linux-musl
```

### 4. Package release archives & SHA-256 checksums

```powershell
powershell -ExecutionPolicy Bypass -File .\scripts\package-release.ps1
```

Outputs Windows `.zip`, Linux musl `.tar.gz` archives, and `target\dist\SHA256SUMS.txt`.

## Configuration

Copy [config.example.toml](config.example.toml) to the path printed by `zyra --doctor` (defaults to `~/.config/zyra/config.toml`; honors `XDG_CONFIG_HOME`, `XDG_DATA_HOME`, `XDG_CACHE_HOME`).

```toml
[agent]
default_model = "my-model"
permission_mode = "ask" # plan | ask | accept-edits | auto | yolo

[providers.remote]
type = "openai-compatible" # openai-compatible | openai-responses | anthropic
base_url = "https://your-provider.example/v1"
api_key_env = "MY_PROVIDER_API_KEY"

[models.my-model]
provider = "remote"
id = "provider-model-id"
context_window = 65536
max_output_tokens = 8192
stream = true

[tui.paste]
enabled = true
auto_collapse = true
min_lines = 5
min_characters = 500
show_line_count = true
show_size = false
show_tokens = false
syntax_highlighting = true
persist_history = true
disk_spill_threshold_mb = 2
```

Set `MY_PROVIDER_API_KEY` in your environment before launching Zyra (never commit secrets into `config.toml` or your repo).

Optional sections in `config.toml`:
- `[lsp.<ext>]` — Language server configuration (e.g. `rust-analyzer` for `rs`).
- `[mcp.<name>]` — Stdio MCP server entries (`program`, `args`, `timeout_ms`).
- `[hooks]` — `pre_edit`, `post_edit`, `pre_command` direct executable hooks.
- `[process_policy]` — `max_memory_mb` and `max_cpu_seconds` limits (Windows Job Objects / Unix `setrlimit`).
- `[bindings]` — Custom `Ctrl+<key>` bindings (`palette`, `details`, `tasks`, `search`, `quit`).

## Usage & Shortcuts

### CLI flags

- `zyra --workspace <DIR>` — Open a workspace (defaults to `.`)
- `zyra --model <PROFILE>` — Override the default model profile
- `zyra --yolo` — Start in YOLO mode (auto-approve edits & commands)
- `zyra --prompt "<TEXT>"` / `-p` — Run headless (`--approve` to approve requested actions)
- `zyra resume --session-id <ID>` or `zyra --resume [ID|last]` / `-c` — Resume a previous session
- `zyra --acp` — Run as a newline-delimited JSON-RPC 2.0 ACP server on stdio
- `zyra --doctor` — Print config/data paths and validate `config.toml`

### Keybindings

- `Enter` submit (or open preview when focused on a paste pill) · `Shift+Enter` / `Ctrl+J` newline
- `Ctrl+P` command palette · `Shift+Tab` cycle permission mode · `Ctrl+O` expand/collapse tool details (or focused paste)
- `Ctrl+T` toggle task pane · `Ctrl+R` search session history · `Ctrl+Z` / `Ctrl+Y` undo / redo in composer
- `PageUp` / `PageDown` scroll conversation · `Esc` close modal / interrupt active turn · `Ctrl+C` clear input (on empty: interrupt / twice to exit) · `Ctrl+D` exit on empty prompt

### Slash commands

- **Model & mode**: `/model`, `/models` (fetches live `/models` from active endpoint; press `f` inside picker to refresh), `/config` (edit endpoint URL, provider type, API key, model ID, per-model `context_window` and `max_output_tokens`; also `/config context <n>` and `/config max-output <n>`), `/thinking`, `/reasoning`, `/mode`, `/plan`, `/build`, `/yolo`, `/providers`
- **Sessions & tasks**: `/resume`, `/sessions [--all|--archived]`, `/history search <q>`, `/new`, `/rename`, `/pin`, `/unpin`, `/archive`, `/unarchive`, `/fork`, `/delete-session <id>`, `/tasks [list|add|done|clear|pane]`, `/export [md|json]`
- **Smart Paste**: `/paste`, `/paste list`, `/paste preview <id>`, `/paste edit <id>`, `/paste expand`, `/paste collapse`, `/paste clear`, `/paste settings`
- **Workspace & tools**: `/files`, `/search`, `/symbols <path>`, `/lsp <op> <path> [line] [col]`, `/index [query]`, `/deps <path>`, `/bg <cmd>`, `/jobs`, `/job <id>`, `/kill <id>`, `/skills`, `/skill <name>`, `/mcp [tools <server>]`, `/subagents`, `/queue [clear|drop <n>]`
- **Checkpoints & context**: `/checkpoints`, `/diff [id]`, `/undo`, `/redo`, `/rewind <id>`, `/output [id]`, `/compact [preview]`, `/compression [on|off]`, `/usage`, `/status`, `/doctor`, `/help`

Set `NO_COLOR=1` to disable ANSI colors and `ZYRA_ASCII=1` for plain ASCII borders and glyphs.

## Verification

```sh
cargo fmt --all -- --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
cargo test --locked --test language_server -- --ignored --nocapture
cargo test --release --locked --test benchmarks -- --ignored --nocapture
```

[Architecture](ARCHITECTURE.md) · [Roadmap](ROADMAP.md) · [Changelog](CHANGELOG.md) · [Verification log](PROGRESS.md)
