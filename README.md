<div align="center">

# Zyra

**A native terminal coding agent for your workspace and your LLM endpoint.**

[![Releases](https://img.shields.io/github/v/release/Thanawatttt/Zyra?label=release&color=2563eb)](https://github.com/Thanawatttt/Zyra/releases)
[![CI](https://github.com/Thanawatttt/Zyra/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/Thanawatttt/Zyra/actions/workflows/ci.yml)
[![Rust 1.88+](https://img.shields.io/badge/Rust-1.88%2B-orange)](https://www.rust-lang.org/)
[![MIT license](https://img.shields.io/badge/License-MIT-green)](LICENSE)

[Install](#install-a-prebuilt-binary) · [Configure](#connect-a-model) · [Skills](#install-and-run-a-skill) · [MCP](#connect-an-mcp-server) · [Web search](#enable-web-search) · [Build from source](#build-from-source)

</div>

Zyra is written in Rust and uses a Ratatui/Crossterm interface with a background worker for network and workspace operations. It searches and edits files with revision checks and keeps sessions, pastes, and checkpoints in local SQLite.

## Install a prebuilt binary

The installers download the latest [GitHub Release](https://github.com/Thanawatttt/Zyra/releases), verify its SHA-256 checksum, and install for your user account. Cargo and build tools are optional for these installs.

### Linux x86-64 or ARM64

```bash
curl -fsSL https://raw.githubusercontent.com/Thanawatttt/Zyra/main/scripts/install-release.sh | bash
```

Zyra installs to `~/.local/bin/zyra`. If that directory is missing from your `PATH`, add it in your shell profile or run this for the current Bash session.

```bash
export PATH="$HOME/.local/bin:$PATH"
```

### Windows x64

Run this in PowerShell.

```powershell
irm https://raw.githubusercontent.com/Thanawatttt/Zyra/main/scripts/install-release.ps1 | iex
```

Zyra installs to `%USERPROFILE%\.local\bin\zyra.exe`. The installer adds that directory to your user `PATH` and the current PowerShell session.

Run `zyra --doctor` to find the configuration path, [connect a model](#connect-a-model), then launch Zyra with `zyra --workspace <project-folder>`. You can also download and extract the ZIP or tarball directly from [GitHub Releases](https://github.com/Thanawatttt/Zyra/releases).

## Connect a model

Copy [config.example.toml](config.example.toml) to the configuration path shown by `zyra --doctor`. For a remote endpoint, use a profile like the one below and set `MY_PROVIDER_API_KEY` in your environment before launching Zyra.

```toml
[agent]
default_model = "my-model"
permission_mode = "ask"

[providers.remote]
type = "openai-compatible"
base_url = "https://your-provider.example/v1"
api_key_env = "MY_PROVIDER_API_KEY"

[models.my-model]
provider = "remote"
id = "provider-model-id"
context_window = 65536
max_output_tokens = 8192
stream = true
```

Zyra supports `openai-compatible`, `openai-responses`, and `anthropic` endpoints. Use `/config` to edit endpoint and model settings from the TUI, and `/models` to fetch the active endpoint's model list. See the [example configuration](config.example.toml) for local endpoints, retries, permissions, and paste settings.

## Use Zyra

### Workspace memory and updates

Starting a new session in the same workspace, including with `/new`, carries over a short local digest of recent requests and outcomes. It is reference context for the next prompt. Use `/memory` to inspect it, `/new --clean` to start fresh for one session, or `[context].workspace_memory = false` to disable it.

Zyra checks GitHub Releases when the interactive terminal opens and shows an update notice if a newer stable version is available. Use `/update check` to check again, `/update` to install a verified package, or `/update auto on` to enable automatic installation at startup. Restart Zyra after an update is installed. Prebuilt updates are available for Windows x64 and Linux x86-64 or ARM64.

| Feature | What you can do |
| --- | --- |
| **Workspace tools** | Search files in parallel, apply Hashline edits or unified patches, inspect syntax with Tree-sitter, and use persistent LSP clients for operations such as cross-file renames. |
| **Sessions and checkpoints** | Resume, fork, pin, archive, or export sessions. Inspect changes with `/diff` and restore an earlier workspace state with `/rewind`. |
| **Smart Paste** | Collapse large pastes into inline previews. Expand, edit, or copy them, including pastes received through Windows ConPTY, SSH, and tmux. |
| **Model and task controls** | Switch models and reasoning levels, track activity and tool results, and keep a task pane open while working. |
| **Integrations** | Run reusable Markdown skills, call tools on configured stdio MCP servers, or run Zyra as a stdio ACP server. |
| **Web search and questions** | Let the agent look up sources and ask for an answer in the terminal when it needs a decision. |

### Permission modes

Press `Shift+Tab` to cycle modes or open `/mode` to choose one.

| Mode | Edits and commands |
| --- | --- |
| **Plan** | Read-only exploration. |
| **Ask** | Prompts for edits and commands. |
| **Edit** (`accept-edits`) | Accepts ordinary edits and prompts for commands. |
| **Auto** | Accepts edits and explicitly allowlisted programs. |
| **YOLO** | Auto-approves edits and commands. Workspace path protections, denied programs, revision checks, and checkpoint journaling still apply. |

### Keyboard shortcuts

| Shortcut | Action |
| --- | --- |
| `Enter` · `Shift+Enter` or `Ctrl+J` | Submit or insert a newline. On a focused paste, `Enter` opens the preview. |
| `Ctrl+P` · `Ctrl+O` | Open the command palette or toggle tool and paste details. |
| `Ctrl+T` · `Ctrl+R` | Toggle the session pane with tasks, token usage, and the latest edited file, or search session history. |
| `Ctrl+Z` · `Ctrl+Y` | Undo or redo in the composer. |
| `PageUp` · `PageDown` | Scroll the conversation. |
| `Esc` | Close a modal or interrupt the active turn. |
| `Ctrl+C` · `Ctrl+D` | Clear input with `Ctrl+C`. On an empty prompt, press it to interrupt and again to exit, or use `Ctrl+D` to exit. |

<details>
<summary><strong>CLI flags and slash commands</strong></summary>

| CLI flag or command | Purpose |
| --- | --- |
| `zyra --workspace <DIR>` | Open a project folder. Defaults to the current directory. |
| `zyra --model <PROFILE>` | Select a configured model profile. |
| `zyra --yolo` | Start in YOLO mode. |
| `zyra -p "<TEXT>"` | Run headless. Use `--approve` to approve requested actions. |
| `zyra --resume [ID\|last]` or `zyra -c` | Resume a session. Also available as `zyra resume --session-id <ID>`. |
| `zyra --acp` | Run the stdio ACP server. |
| `zyra --doctor` | Show configuration, data, and cache paths and validate existing config. |

| In the TUI | Commands |
| --- | --- |
| Models and modes | `/model`, `/models`, `/config`, `/thinking`, `/reasoning`, `/mode`, `/plan`, `/build`, `/yolo`, `/providers` |
| Sessions and tasks | `/resume`, `/sessions`, `/history search <q>`, `/new`, `/rename`, `/pin`, `/unpin`, `/archive`, `/unarchive`, `/fork`, `/delete-session <id>`, `/tasks`, `/export` |
| Paste | `/paste`, `/paste list`, `/paste preview <id>`, `/paste edit <id>`, `/paste expand`, `/paste collapse`, `/paste clear`, `/paste settings` |
| Workspace and jobs | `/files`, `/search`, `/symbols <path>`, `/lsp`, `/index`, `/deps <path>`, `/bg <cmd>`, `/jobs`, `/job <id>`, `/kill <id>`, `/skills`, `/skill <name>`, `/skill run <name> <task>`, `/mcp`, `/mcp tools <server>`, `/subagents`, `/queue` |
| Checkpoints and context | `/checkpoints`, `/diff [id]`, `/undo`, `/redo`, `/rewind <id>`, `/output [id]`, `/compact`, `/compression`, `/usage`, `/status`, `/doctor`, `/help` |

Zyra automatically compacts older context at `[context].compact_threshold` (85% of the estimated input budget by default). Run `/compact` to compact the current session now, or `/compact preview` to inspect the estimated savings. The composer briefly shows **Compacting context**, followed by the estimated before and after token counts. The compacted context is reused on later requests and after resuming the session. The full conversation remains available in history and exports.

Set `NO_COLOR=1` to disable ANSI colors or `ZYRA_ASCII=1` for ASCII borders and glyphs.

</details>

### Review file edits

Tool cards summarize the command run by `execute` or `verify`, and the query or file scope used by `explore`. Press `Ctrl+O` for full details and the `/output` command for archived output. A small rotating arc above the composer accompanies the latest progress update or active tool. Each update replaces the previous one and stays out of the conversation history.

Zyra shows the file path and a colored Hashline diff in the conversation as soon as an edit lands. A row has the change sign, the line number, its short hash, and the source text.

```diff
File: src/lib.rs (Edited)
- 12:9f21 | let timeout = 15;
+ 12:4c83 | let timeout = 30;
```

Removed rows use the original file's anchors and added rows use the updated file's anchors. Press `Ctrl+O` to expand the card and reveal its checkpoint command. Use `/diff` for the latest applied checkpoint or `/diff <checkpoint-id>` to reopen a specific change. Large changes show a bounded preview. The *Ask* approval dialog also shows proposed edits in Hashline format.

## Install and run a skill

A skill is a Markdown file containing a reusable workflow. To install it for a project, create `.zyra/skills/<name>/SKILL.md` in that workspace. To share it across projects, put it in the `skills/<name>/SKILL.md` folder next to the configuration file shown by `zyra --doctor`. You can also install a standalone `<name>.md` in either skills folder. When names match, the workspace copy takes priority.

For example, save this as `.zyra/skills/review/SKILL.md`:

```markdown
---
name: review
description: Review changes for correctness and missing tests.
---
Read the changed files and their tests. Report concrete findings with file paths
and line numbers. Summarize verification gaps.
```

- `/skills` lists installed skills and their paths.
- `/skill review` previews the instructions.
- `/skill run review Check the latest changes` sends the instructions and task to the model in the active session, using the current permission mode.

## Enable web search

Add this section to your Zyra configuration, set `BRAVE_SEARCH_API_KEY` in your environment, and restart Zyra. Get a key from the [Brave Search API](https://brave.com/search/api/).

```toml
[web_search]
api_key_env = "BRAVE_SEARCH_API_KEY"
```

Ask Zyra to search the web for a topic and cite its sources. Zyra sends the search query to Brave and returns result titles, URLs, and snippets to the model. Leave the section out to keep web search disabled.

## Answer an agent question

When the agent needs a decision, Zyra opens an **Agent question** dialog without replacing your draft. Type or paste your response, then press `Enter` to resume the turn with your answer. Use `Shift+Enter` or `Ctrl+J` for a new line, `Esc` to skip, or `Ctrl+C` to cancel the turn. In headless and ACP sessions, the tool reports that an interactive answer is unavailable.

## Connect an MCP server

Zyra supports locally launched **stdio** MCP servers. Install the server using its own instructions, then add a named entry to your Zyra config and restart the app.

For example, with Node.js and npm installed, install the reference Memory server from your home directory:

```sh
npm install --prefix ./zyra-mcp @modelcontextprotocol/server-memory
```

Point `args` at the installed entry point using its absolute path. On Windows, use a TOML literal string such as `'C:\Users\you\zyra-mcp\node_modules\@modelcontextprotocol\server-memory\dist\index.js'`.

```toml
[mcp.memory]
program = "node"
args = ["/home/you/zyra-mcp/node_modules/@modelcontextprotocol/server-memory/dist/index.js"]
timeout_ms = 15000
# env_vars = ["MEMORY_FILE_PATH"]
```

The executable must be on `PATH`. If the server needs additional environment variables, set their values before launching Zyra and list their names in `env_vars`.

Run `/mcp` to list configured servers and `/mcp tools memory` to see the server's tools. Then ask Zyra to use the named server in a prompt. Zyra reuses the connection within the active session. Agent-initiated MCP calls follow the permission mode. *Plan* blocks them, *Ask* and *Edit* prompt, and *Auto* can call servers with allowlisted executables. MCP servers run with your local user's OS permissions.

## Build from source

Install [Rust 1.88 or newer](https://rustup.rs/). Bundled SQLite and Tree-sitter grammars also need a C compiler.

```sh
git clone https://github.com/Thanawatttt/Zyra.git
cd Zyra
```

### Windows

Install the Visual Studio C++ Build Tools for MSVC, then run:

```powershell
cargo build --release --locked
.\target\release\zyra.exe --doctor
```

For a per-user install, run `powershell -ExecutionPolicy Bypass -File .\scripts\install.ps1` and add `$HOME\.local\bin` to your `PATH`. The [uninstall script](scripts/uninstall.ps1) preserves configuration and session data.

### Linux and macOS

Install GCC or Clang. On Rocky Linux, use `sudo dnf install -y gcc`.

```sh
sh scripts/install.sh
export PATH="$HOME/.local/bin:$PATH"
zyra --doctor
zyra --workspace /path/to/project
```

The installer accepts a prebuilt binary with `sh scripts/install.sh ./zyra` and honors `PREFIX` for a custom install location. Run `sh scripts/uninstall.sh` to remove the executable and keep local data.

<details>
<summary><strong>Linux musl builds and release packaging</strong></summary>

On Linux, install the musl C toolchain (for example, `musl-tools` on Ubuntu), then build the x86-64 target.

```sh
rustup target add x86_64-unknown-linux-musl
cargo build --release --locked --target x86_64-unknown-linux-musl
```

On Windows, with Zig on `PATH` and Rust's `rust-lld` available, build the x86-64 and ARM64 Linux musl targets.

```powershell
powershell -ExecutionPolicy Bypass -File .\scripts\build-musl.ps1
```

Run `powershell -ExecutionPolicy Bypass -File .\scripts\package-release.ps1` to package the available Windows and Linux musl builds into `target/dist` and generate `SHA256SUMS.txt`.

The [Release workflow](.github/workflows/release.yml) runs when a `v*` tag is pushed. It builds and smoke-tests the Windows x64, Linux x86-64, and Linux ARM64 binaries, then publishes the archives and a shared checksum manifest. Use a tag matching the version in `Cargo.toml`, for example `v0.2.5`.

</details>

## Development

```sh
cargo fmt --all -- --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
```

<details>
<summary><strong>Language server checks and benchmarks</strong></summary>

```sh
cargo test --locked --test language_server -- --ignored --nocapture
cargo test --release --locked --test benchmarks -- --ignored --nocapture
```

</details>

[Architecture](ARCHITECTURE.md) · [Roadmap](ROADMAP.md) · [Changelog](CHANGELOG.md) · [Verification log](PROGRESS.md) · [License](LICENSE)
