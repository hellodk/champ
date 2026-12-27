# Champ

[![CI](https://github.com/hellodk/champ/actions/workflows/ci.yml/badge.svg)](https://github.com/hellodk/champ/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/github/license/hellodk/champ)](LICENSE)
[![Release](https://img.shields.io/github/v/release/hellodk/champ)](https://github.com/hellodk/champ/releases/latest)

**Local-first, security-visible coding agent** for the **terminal** and **VS Code** — a self-hosted stack with explicit approvals and audit, not a drop-in replacement for another vendor’s agent. Single native Rust `champ` binary (no Node.js required at runtime), Ollama / OpenAI-compatible defaults, task-aware routing, hybrid RAG index, headless LSP, MCP, policy-gated tools, and hash-chained audit.

```mermaid
flowchart LR
    U["You (Terminal / VS Code)"] --> C["champ (Native Rust Binary)"]
    C --> A["Agent Loop"]
    A --> P["Policy · Approvals · Bubblewrap · Audit Log"]
    A --> I["Hybrid RAG Index · Headless LSP"]
    A --> E["Teams (--worktree) · MCP · Plugins · Skills"]
    A --> M["Ollama / OpenAI-Compatible Endpoint"]
```

This `README.md` is the **single comprehensive User Guide & Reference** for Champ. Deep-dive guides, contracts, and architecture live under [docs/](docs/README.md): [Install](docs/INSTALL.md) · [Rust CLI & TUI](docs/RUST_CLI_USAGE.md) · [Config](docs/CONFIG.md) · [Policy](docs/POLICY.md) · [Sandbox](docs/SANDBOX.md) · [Security](docs/SECURITY_POSITIONING.md) · [Tools](docs/TOOLS_REFERENCE.md).

---

## Table of Contents

- [Why Champ](#why-champ)
- [How Champ compares](#how-champ-compares)
- [Who should use Champ](#who-should-use-champ)
- [Engineering roadmap](#engineering-roadmap)
- [Platforms](#platforms)
- [Install](#install)
- [Quickstart](#quickstart)
- [5-Minute Recipes](#5-minute-recipes)
- [Native Rust TUI & REPL](#native-rust-tui--repl)
- [Models & Providers](#models--providers)
- [Extensibility & Operations](#extensibility--operations)
  - [Skills & Rules](#skills--rules)
  - [MCP (Model Context Protocol)](#mcp-model-context-protocol)
  - [LSP (Language Server Protocol)](#lsp-language-server-protocol)
  - [Plugins](#plugins)
  - [Teams & Subagents](#teams--subagents)
  - [Policy, Approvals, Isolation & Audit](#policy-approvals-isolation--audit)
  - [Review Queue & Turn Checkpoints](#review-queue--turn-checkpoints)
  - [Kanban Board](#kanban-board)
  - [Index & Semantic Search](#index--semantic-search)
  - [Remote Server & Connect](#remote-server--connect)
  - [VS Code Extension](#vs-code-extension)
- [Config & Environment Variables](#config--environment-variables)
- [SSH Remote Development & System Dependencies](#ssh-remote-development--system-dependencies)
- [Migration from champ-ts](#migration-from-champ-ts)
- [Development](#development)
- [License](#license)

---

## Why Champ

| Concern | What you get |
|--------|----------------|
| **Local-first** | Ollama + OpenAI-compatible defaults — no cloud API key required |
| **Trust & Safety** | Structured approval previews (diffs, shell commands, paths), layered policy, Bubblewrap (`bwrap`), hash-chained `.champ/audit.jsonl` |
| **Terminal-native** | Single **Rust** `champ` binary with full-screen Ratatui TUI (`champ --tui`), line REPL (`champ --repl`), one-shot mode, and NDJSON `--rpc` |
| **IDE depth** | VS Code sidebar, inline completions, `@`-context, hunk diffs, LSP tools, multi-session tabs |
| **Intelligence** | Hybrid `champ index search` / `codebase_search` (vector + lexical), headless LSP pool, SmartRouter |

---

## How Champ compares

Honest **UX-only** snapshot (terminal + IDE surfaces, not model quality). Scores are relative — see [Engineering roadmap](#engineering-roadmap) for open work and release milestones.

| Dimension | Typical terminal agent | Typical IDE chat extension | Typical git-diff agent | **Champ** |
|-----------|------------------------|----------------------------|------------------------|-----------|
| **Terminal polish** | Often high | — | Low (by design) | **Mid–high** — Ratatui TUI/REPL/RPC with mouse & multiline support; legacy Ink TUI retired in v3 |
| **IDE polish** | Weak / optional | Often high (chat-native) | — | **Mid** — broad panels (MCP, teams, memory); chat shell is Preact + typed bootstrap (`chat-shell-bootstrap.ts`) |
| **Approvals & trust** | Varies | Often strong diff review | Git diff review | **Strong** — structured previews, policy profiles, Bubblewrap, hash-chained audit |
| **Local / offline LLM** | Often cloud-first | Provider-dependent | API-flexible | **Strong** — Ollama defaults, endpoint-first onboarding, **no Node for the Rust CLI** |
| **Complexity** | Medium | Low–medium in VS Code | **Low** | **High** — many commands, TUI screens, extension panels; payoff is depth for self-hosted teams |

**Strengths:** security-visible UX, local-first installs, terminal **and** IDE breadth (sessions, teams, MCP, LSP tools, checkpoints).  
**Gaps vs polished daily drivers:** extension still carries a legacy TS agent loop when `champ.experimental.rustAgent` is set to `false` (default is `true`, native RPC), and has smaller public adoption than mainstream agents.

---

## Who should use Champ

| You | Verdict |
|-----|---------|
| Self-hosted / regulated team pilot with local LLMs, want approvals + audit | **Good fit** — pin a release, run `champ doctor`, use Rust `champ` as the default CLI |
| Polished single-vendor terminal **or** IDE daily driver with one UX everywhere | **Not yet** — Champ is wider but less single-stack coherent |
| Enterprise SLA with one behavior everywhere CLI↔IDE | **Late beta** — track [Engineering roadmap](#engineering-roadmap); extension default agent is native RPC (v3.0) |

---

## Engineering roadmap

Champ ships **one headless path** (native Rust `champ`) and **one IDE path** (VS Code extension with default native RPC agent). **v3.0.0** removed the published `champ-ts` npm global CLI.

| Track | GitHub | Status (Dec 2026) |
|-------|--------|-------------------|
| **README & positioning** | [#528](https://github.com/hellodk/champ/issues/528) | **Landed** — comparison table, quickstart, migration timeline (PR #524) |
| **Rust zero-delegate** | [#527](https://github.com/hellodk/champ/issues/527) | **Closed** — `ts_delegate` removed; Rust-only integration gate |
| **Ratatui P0 parity** | [#526](https://github.com/hellodk/champ/issues/526) | **Closed** — W-VERIFY V.1 (#619) |
| **TS CLI sunset (v3)** | [#525](https://github.com/hellodk/champ/issues/525) | **Closed** — metadata-only npm; no global `champ-ts` (#621) |
| **Webview main.js retirement** | [#600](https://github.com/hellodk/champ/issues/600) | **Closed** — `chat-shell-bootstrap.ts` (#621) |

**Plans & gates:** [TS sunset + UX plan](docs/plans/TS_SUNSET_UX_README_PLAN.md) (execution order), [Engineering roadmap](docs/IMPLEMENTATION_PLAN.md) (CI gates and workstream table). Sync GitHub epics with `scripts/create-ts-sunset-roadmap-github-issues.sh --apply`.

**Release cadence:** conventional commits on `master` open an auto-merge version PR ([Releasing](docs/RELEASING.md)); **v3.0.0** removed the published TypeScript global CLI, **v3.1.0** is the latest tagged release on `master`, and **v2.22.x** remains the last line with optional `champ-ts` install.

---

## Platforms

| Environment | `champ` CLI | VS Code | Notes |
|-------------|------------|---------|--------|
| Linux (glibc) | ✅ | ✅ | Primary CI; Bubblewrap (`bwrap`) OS isolation supported |
| macOS (arm64 / x64) | ✅ | ✅ | Release + CI |
| Windows (MSVC) | ✅ | ✅ | `scripts/install.ps1` (routine CI runs Linux amd64 + macOS arm64) |
| WSL2 | ✅ | ✅ | Recommended inside WSL for Linux tooling |
| Node.js | **Not required** for Rust `champ` | Bundled with VS Code 1.95+ | Node 20+ for extension/webview development only |

---

## Install

Full install matrix: [docs/INSTALL.md](docs/INSTALL.md).

### Headless CLI (recommended)

**Linux / macOS:**

```bash
curl -fsSL https://github.com/hellodk/champ/releases/latest/download/install.sh | bash
```

Or run `install.sh` / `scripts/install.sh` from a checkout. Defaults to `~/.local/bin` (`CHAMP_PREFIX` overrides) and installs the **native Rust** binary. Add to your shell profile if needed:

```bash
export PATH="$HOME/.local/bin:$PATH"
champ --version
```

**Windows (PowerShell):**

```powershell
irm https://raw.githubusercontent.com/hellodk/champ/master/scripts/install.ps1 | iex
```

### Restricted networks (git clone)

When release downloads are blocked on a restricted network but `git clone` works:

```bash
git clone https://github.com/hellodk/champ.git
cd champ
CHAMP_RUST_ONLY=1 ./scripts/install-from-git.sh
```

Update an existing clone:

```bash
cd /path/to/champ
git pull --ff-only
CHAMP_RUST_ONLY=1 ./scripts/install-from-git.sh
```

Build manually from source:

```bash
cd cli-rs && cargo build --release --features tui
install -m 0755 target/release/champ ~/.local/bin/champ
```

### VS Code extension

```bash
scripts/champ install          # latest release VSIX
# or build from source:
pnpm install && pnpm run compile && pnpm dlx @vscode/vsce package --no-dependencies
code --install-extension champ-<version>.vsix
```

---

## Quickstart

Three steps after [install](#install):

```bash
# 1. Install (see Install section) then initialize providers — Ollama quick path:
champ setup --yes --ollama

# 2. Smoke-check deps, endpoints, and isolation
champ doctor

# 3. Terminal agent or VS Code
champ --tui
# or: scripts/champ install   # latest VSIX
```

**Common next steps**

```bash
champ provider onboard http://localhost:11434          # any OpenAI-compatible URL
champ "summarize src/ and list risks"                 # one-shot
echo "explain Cargo.toml" | champ -                    # pipe stdin
champ index --rebuild && champ index search "auth"     # native index (no champ-ts)
champ update --check
```

Model replies go to **stdout**; diagnostics, approval prompts, and logs go to **stderr**.

---

## 5-Minute Recipes

**1. Review a PR safely (read-only mode)**

```bash
git diff main...HEAD | champ --permission-profile read-only "review this diff for bugs, security risks, and missing tests"
```

**2. Air-gapped local Ollama + Bubblewrap sandbox**

```bash
champ setup --yes --ollama
champ index --rebuild
champ --permission-profile supervised "explain how auth middleware validates tokens"
# Linux defaults to bwrap Auto isolation (fails closed if unavailable)
```

**3. Run a parallel 2-agent team in isolated git worktrees**

```bash
champ team list
champ team run dev --worktree "split API handler updates and unit tests across two agents"
```

**4. Debug a remote host over `ssh://` (OpenSSH >= 8.4)**

```bash
champ ssh://ops@prod-01:2222/etc/nginx "check git status and recent nginx errors"
```

---

## Native Rust TUI & REPL

`champ` / `champ --tui` run the **native Ratatui** terminal UI in the Rust binary. **Node.js is not required** and the CLI does not spawn a TypeScript TUI. See [Migration from champ-ts](#migration-from-champ-ts) for upgrades from v2.

Launch modes:

| Invocation | Mode |
|------------|------|
| `champ` | Full-screen Ratatui TUI when stdin is a TTY |
| `champ --tui` | Force the full-screen TUI |
| `champ --repl` (or `-r`) | Interactive line REPL (ideal over minimal terminals or piped scripts) |
| `champ --rpc` | Newline-delimited JSON-RPC over stdin/stdout |
| `champ "<task>"` | One-shot agent turn (`--json` emits structured JSONL events) |
| `champ --session <id>` | Create or resume a persistent JSONL session in `.champ/sessions/` |

### Local Shell Execution (`!<cmd>` & `run_terminal_cmd`)

- **Interactive `!` shell escape**: Prefix any prompt in the TUI or REPL with `!` to execute a local shell command directly in your workspace without invoking the LLM:
  ```text
  ! ls -ltr
  !git status --short
  ```
- **Agent shell tool (`run_terminal_cmd`)**: Supports foreground commands and background jobs (`background: true`), managed via `list_terminal_jobs`, `read_terminal_job`, and `kill_terminal_job` (strictly scoped to the active canonical workspace).

### Permission Profiles

| Profile | Flag / Setting | Behavior |
|---------|----------------|----------|
| `read-only` | `--permission-profile read-only` | Denies all state-changing file/shell tools |
| `supervised` _(default)_ | `--permission-profile supervised` | Prompts for approval on writes and shell commands (non-interactive denies unless `-y`) |
| `autonomous` | `--permission-profile autonomous` or `-y` / `--yes` | Auto-approves allowed tools (never bypasses explicit policy `DENY` or protected security files) |

### TUI Keyboard Shortcuts (v8 Adaptive Cockpit)

The native TUI defaults to **Light** theme (`--theme dark`, `Ctrl+T`, or `/theme dark|light` switches anytime), uses a borderless hairline layout with a Context Rail (**visible by default on wide terminals `>= 100` cols**; toggle anytime with `Ctrl+B`), full mouse support across slash commands and modals, and avoids GNOME/macOS `F1`/`F10` dependencies:

| Key | Action |
|-----|--------|
| `Ctrl+P` | Open searchable Actions palette (models, onboarding, inspectors, doctor, theme) |
| `Ctrl+B` | Toggle Context Rail (split pane on `>= 100` cols; overlay drawer on narrow screens) |
| `Shift+Tab` | Cycle permission mode (`supervised` → `read-only` → `autonomous`) |
| `Ctrl+T` | Toggle Light / Dark theme |
| `Ctrl+J` | Toggle Background Jobs inspector |
| `?` | Toggle shortcuts help overlay (when input is empty) |
| `R` | Retry last failed prompt (when input is empty) |
| `Ctrl+E` | Expand/collapse latest tool card (navigate with `Left`/`Right`/`Up`/`Down`) |
| `Ctrl+G` | Open workspace details modal |
| `Ctrl+L` | Clear transcript |
| `Tab` | Accept selected `/` command, `@` file, or skill autocomplete |
| `Shift+Enter` / `Alt+Enter` | Insert newline in multi-line prompt composer |
| `Up` / `Down` | Navigate autocomplete popup, multi-line input, or prompt history |
| `PgUp` / `PgDn` / `Ctrl+Up` / `Ctrl+Down` | Scroll transcript |
| `Esc` | Return to Chat from inspector, or dismiss modal / expanded tool card |
| `Ctrl+C` | Abort active turn (or clear input; press when empty to quit) |
| `Ctrl+D` | Exit TUI immediately |

_(Legacy `F2`–`F12` bindings remain available as silent aliases.)_

### Slash `/` Commands

| Command | Effect |
|---------|--------|
| `/help` | List all slash commands |
| `/onboard` | Launch interactive 3-step endpoint-first onboarding modal (URL probe → masked auth / `env:VAR` → Auto Mode / capability picker) |
| `/model [target]` | Open interactive model picker (with `[+ Add / Onboard Endpoint]`) or switch to `<provider/model>` |
| `/doctor` | Run connectivity, OpenSSH, and dependency diagnostics modal |
| `/mode <read-only\|supervised\|autonomous>` | Switch permission profile mid-session |
| `/compact` | Compact conversation context immediately (works on short and long sessions) |
| `/session [id]` | List sessions or load/resume `<id>` |
| `/rewind [checkpoint-id]` | Restore file checkpoint (text & binary) and truncate session log by turn boundary |
| `/plan` | Open task plan modal |
| `/details` | Open workspace context drawer |
| `/skill <name>` / `/skills` | Activate a skill or list all available skills |
| `/<skill> [args]` | Invoke any built-in, user, or plugin skill directly |
| `/mcp` | Show configured MCP servers and tool counts |
| `/lsp` | Show LSP server status |
| `/plugins` | List loaded plugins |
| `/jobs` / `/tasks` / `/kill-job <id>` | Inspect or terminate workspace background shell jobs |
| `/allow-session <tool>` | Cache session-level approval for `<tool>` |
| `/sandbox` | Inspect or toggle OS sandbox (`bwrap`) status |
| `/endpoints` / `/providers` | Open endpoint management modal (edit, toggle, clear credential, delete) |
| `/logs` | Open diagnostic log viewer |
| `/settings` / `/sessions` / `/theme [light\|dark]` | Open Settings modal, Sessions modal, or switch Light/Dark theme |
| `/clear` / `/quit` / `/exit` | Clear conversation history or exit |

---

## Models & Providers

Endpoints are stored in `~/.champ/providers.json` (mode `0600`) and shared between the CLI and VS Code extension. Secrets live in environment variables or the OS keyring (CLI + extension), never plaintext in JSON.

### Provider & Model Commands

```bash
champ provider list
champ provider onboard <url> [--api-key <key>] [--endpoint <name>]
champ provider add <id> --provider ollama|openai-compatible [--base-url <url>] [--model <m>] [--api-key-env <VAR>]
champ provider edit <id> [--base-url <url>] [--model <m>] [--name <n>]
champ provider remove <id>
champ provider discover <id>
champ provider test <id> [--inference]

champ models [refresh] [--endpoint <id>] [--details]
champ model use <endpoint-id>/<model-id> [--workspace]
champ model assign <default|coding|chat|completion|embedding> <endpoint-id>/<model-id>
champ model smart [--preference quality|balanced|fast]
champ model scope <endpoint|pool|global> [id] [--allow-cloud]
champ model pool add <name> <id1,id2,...>
champ model pool remove <id>
champ model failover <on|off> [--max-attempts <1-3>]

champ config routing auto|manual
champ routing explain
```

### Selection Precedence (highest wins)

1. **CLI flags**: `--provider`, `--base-url`, `--model`, `--api-key` (or `CHAMP_PROVIDER`, `CHAMP_BASE_URL`, `CHAMP_MODEL`, `CHAMP_API_KEY`)
2. **Workspace pin**: `<workspace>/.champ/provider.json` (created by `champ model use ... --workspace`)
3. **User registry**: `~/.champ/providers.json` task assignments and `routingMode`
4. **Legacy fallback**: `~/.champ/config.yaml` when `providers.json` has no endpoints

---

## Extensibility & Operations

### Skills & Rules

- **Skills** (`*.md` with YAML frontmatter `name`, `description`, optional `mode`, `allowedTools`):
  - **Built-in (8)**: `/explain`, `/test`, `/refactor`, `/review`, `/commit`, `/doc`, `/fix`, `/optimize`
  - **User skills**: `~/.champ/skills/*.md` and global plugin skills `~/.champ/plugins/*/skills/*.md` (always available, even in untrusted workspaces)
  - **Workspace skills**: `<workspace>/.champ/skills/*.md` and `<workspace>/.champ/plugins/*/skills/*.md` (loaded only when workspace is trusted via `CHAMP_TRUST_WORKSPACE=1` or `~/.champ/trusted-workspaces.json`)
  - **Precedence**: `workspace > user > built-in > user-plugin > plugin`. Workspace plugin skills cannot override built-in skills or shadow built-in slash commands.
  - Run `champ --list-skills` or `--no-skills` to inspect or skip disk skills.
- **Rules**: Loaded via `fetch_rules` from `AGENTS.md`, `CLAUDE.md`, `.cursorrules`, `.champ/rules/*.md`, and `~/.champ/config.yaml` `userRules`.

### MCP (Model Context Protocol)

Configure stdio, HTTP, or SSE MCP servers in **`.champ/mcp.json`** (workspace-trusted) or **`~/.champ/config.yaml`** (`mcp.servers`):

```json
{
  "servers": [
    {
      "name": "filesystem",
      "command": "npx",
      "args": ["-y", "@modelcontextprotocol/server-filesystem", "."],
      "env": { "API_TOKEN": "${env:MY_TOKEN}" }
    },
    {
      "name": "remote-docs",
      "url": "https://mcp.internal.example/sse",
      "transport": "sse",
      "headers": { "Authorization": "Bearer ${env:MCP_TOKEN}" }
    }
  ]
}
```

CLI commands:

```bash
champ mcp status
champ mcp list
champ mcp tools
champ mcp call <qualified_tool> '{"arg":"value"}'
champ mcp serve [--read-only]    # expose Champ workspace tools over stdio MCP
```

Add or remove MCP servers by editing `.champ/mcp.json` (or `mcp.servers` in `~/.champ/config.yaml`). Remote HTTP/SSE MCP endpoints pass SSRF validation; stdio subprocesses run with a strict environment allowlist (`SAFE_SUBPROCESS_ENV_KEYS`).

### LSP (Language Server Protocol)

Native headless LSP client supports `rust-analyzer`, `pyright-langserver`, `typescript-language-server`, `gopls`, and custom servers in **`.champ/lsp.yaml`** (or `.champ/lsp.yml` / `.champ/lsp.json`):

```yaml
servers:
  rust:
    command: rust-analyzer
    fileExtensions: [rs]
  python:
    command: pyright-langserver
    args: ["--stdio"]
    fileExtensions: [py]
  typescript:
    command: typescript-language-server
    args: ["--stdio"]
    fileExtensions: [ts, tsx, js, jsx]
  go:
    command: gopls
    fileExtensions: [go]
```

CLI & agent tools:

```bash
champ lsp status
champ lsp list
champ lsp diagnostics [path]
champ lsp doctor
```

Agent tools: `lsp_diagnostics`, `wait_for_diagnostics`, `lsp_definition`, `lsp_references`, `lsp_hover`, `lsp_document_symbols`, `lsp_workspace_symbols`.

### Plugins

Plugins can provide custom tools, lifecycle hooks (`PreToolUse`, `PostToolUse`), and skill directories (`skillsDir`):

- **Global user plugins**: `~/.champ/plugins/<name>/plugin.json` (discoverable in all workspaces)
- **Workspace plugins**: `<workspace>/.champ/plugins/<name>/plugin.json` or `.champ/plugins.json` (requires trusted workspace; cannot shadow built-in tools or built-in skills/commands)

```bash
champ plugin list
champ plugin inspect <name>
```

Install plugins by placing a plugin directory with `plugin.json` under `~/.champ/plugins/<name>/` or `<workspace>/.champ/plugins/<name>/`.

### Teams & Subagents

Define multi-agent DAG workflows in `.champ/teams/*.yaml` and custom agents in `.champ/agents/*.md`:

```bash
champ team list
champ team run <name> "<task>" [--worktree | --no-worktree] [-y]
champ team history
champ team resume <run-id> [--worktree | --no-worktree]
```

- `--worktree` isolates parallel specialist agents into per-agent git worktrees under `.worktrees/` with `owns` path enforcement so agents never clobber each other.
- Single-agent runs also support `delegate_task` subagents with depth caps and read-only / scoped write enforcement.

### Policy, Approvals, Isolation & Audit

- **Layered policy**: `.champ/policy.json` (workspace) + user policy + session rules (`ALLOW` / `ASK` / `DENY`), with fail-closed symlink & protected-file checks (`.git/`, `.champ/policy.json`, `.champ/audit.jsonl`, `.champ/hooks.json`, `.champ/plugins/`, etc.).
  ```bash
  champ policy show
  champ policy validate
  ```
- **Hash-chained audit log**: Every tool execution and model switch is appended to `.champ/audit.jsonl` with SHA-256 hash chaining.
- **OS Sandboxing (Bubblewrap)**: On Linux, `Auto` mode (default) runs `run_terminal_cmd` shell commands inside Bubblewrap (`bwrap --unshare-all --die-with-parent --new-session`) when installed and the namespace probe succeeds, and **fails closed** when unavailable. Set `CHAMP_REQUIRE_OS_ISOLATION=0` to opt out to the host shell (or `1` to require isolation explicitly). See [docs/SANDBOX.md](docs/SANDBOX.md).

### Review Queue & Turn Checkpoints

- **Pending edit review**:
  ```bash
  champ review list [id]
  champ review show <id>
  champ review diff <id>
  champ review accept <id> [--force]
  champ review reject <id> [--force]
  champ review dismiss <id>
  ```
- **Turn checkpoints**: Agent edits snapshot both UTF-8 text and binary files (`before_content_b64`) under `.champ/checkpoints/<session>.json`. Use `/rewind [checkpoint-id]` in TUI/REPL to restore modified/binary files, remove newly created files, and truncate `.champ/sessions/<id>.jsonl` accurately by turn boundaries.

### Kanban Board

```bash
champ board list [todo|in_progress|blocked|done]
champ board add "<title>" [description]
champ board move <id> <status>
champ board assign <id> <assignee>
champ board remove <id>
```

Persisted atomically at `.champ/board.json` (override with `CHAMP_BOARD_FILE`).

### Index & Semantic Search

```bash
champ index                              # status (same as --status)
champ index --status                     # manifest freshness, file & chunk counts
champ index --rebuild                    # incremental content-addressed vector rebuild
champ index --clear                      # remove cached .idx and manifest
champ index --watch                      # fast (mtime, size) watch loop -> incremental rebuild
champ index search "<query>" [--explain] # hybrid vector + keyword search
```

- `champ index --watch` uses a lightweight `(mtime, size)` metadata scan before reading or SHA-256 hashing files, avoiding unnecessary disk I/O in large repositories.
- Keyword fallback search (`codebase_search` / `champ index search`) automatically skips `.git/`, `node_modules/`, `.worktrees/`, `target/`, `dist/`, `.next/`, `__pycache__/`, and internal `.champ/` runtime files (`sessions/`, `checkpoints/`, `worktrees/`, `logs/`, `jobs/`, `*.json`, `*.jsonl`, `*.lock`) while keeping `.champ/rules/` searchable.

### Remote Server & Connect

`champ server` reads its bearer token from `CHAMP_SERVER_TOKEN` or `~/.champ/server-token.txt` (auto-generated on first run if unset):

```bash
# Start headless HTTP/SSE agent server
export CHAMP_SERVER_TOKEN="$(openssl rand -hex 24)"
champ server --host 127.0.0.1 --port 7777

# Connect from another terminal or over an SSH tunnel
champ connect http://127.0.0.1:7777 --token "$CHAMP_SERVER_TOKEN"
```

### VS Code Extension

1. Open the **Champ** Activity Bar sidebar (shares `~/.champ/providers.json` and `~/.champ/config.yaml` with the CLI).
2. Run **Champ: Configure Provider** (`Cmd/Ctrl + Shift + P`) or use the onboarding wizard.
3. Switch modes (`Agent`, `Ask`, `Manual`, `Plan`, `Composer`) with `Cmd/Ctrl + Shift + M`.
4. Use `@Files(...)`, `@Folders(...)`, `@Code`, `@Symbols(...)`, `@Codebase`, `@Git`, `@Terminal`, `@MCP(...)` in chat, `Tab`/`Esc` for inline ghost-text completions, and `Cmd/Ctrl + K Cmd/Ctrl + I` for inline edits.

---

## Config & Environment Variables

### Files & Precedence

| File | Purpose |
|------|---------|
| `~/.champ/providers.json` | Endpoint registry, task assignments (`default`, `coding`, `chat`, `completion`, `embedding`), `routingMode` (`auto`\|`manual`) |
| `~/.champ/config.yaml` | User settings (`agent.*`, `indexing.*`, `tui.*`, `mcp.servers`, `ssh.*`, `userRules`, `telemetry.*`) |
| `<workspace>/.champ/provider.json` | Workspace-pinned endpoint/model (`champ model use ... --workspace`) |
| `<workspace>/.champ/policy.json` | Workspace tool/path/command policy |
| `<workspace>/.champ/mcp.json` | Workspace MCP server definitions |
| `<workspace>/.champ/lsp.yaml` | Workspace LSP server overrides |

### Config CLI Commands

```bash
champ config show                         # redacted effective settings JSON
champ config get <key>                    # read setting
champ config set <key> <value>            # typed atomic update
champ config edit                         # open config.yaml in $VISUAL / $EDITOR
champ config validate                     # validate YAML + registry
champ config doctor                       # check config, assignments & credentials
champ config export --redact              # machine-readable redacted export
champ config migrate [--dry-run]          # migrate legacy YAML provider blocks to providers.json
champ config scrub-secrets [--dry-run]    # safely remove env-backed inline secrets (preserves keyring entries)
champ config routing <auto|manual>        # set SmartRouter mode
```

### Key Environment Variables

| Variable | Purpose |
|----------|---------|
| `CHAMP_HOME` | Override user config root (default: `$HOME`) |
| `CHAMP_CONFIG` | Override path to `config.yaml` |
| `CHAMP_PROVIDER`, `CHAMP_BASE_URL`, `CHAMP_MODEL`, `CHAMP_API_KEY` | One-shot endpoint/credential overrides |
| `CHAMP_EMBEDDING_MODEL`, `CHAMP_EMBEDDING_PROVIDER` | Embedding model/provider overrides |
| `CHAMP_PERMISSION_PROFILE` | Force `read-only` \| `supervised` \| `autonomous` |
| `CHAMP_TRUST_WORKSPACE=1` | Mark current workspace as trusted |
| `CHAMP_REQUIRE_OS_ISOLATION` | Override Linux Bubblewrap (`bwrap`) OS isolation (`Auto` default fails closed; `0` opts out to host shell, `1` requires isolation) |
| `CHAMP_ISOLATION_ALLOW_NETWORK=1` | Pass `--share-net` inside Bubblewrap sandbox |
| `CHAMP_COMPACT_RATIO` | Auto-compaction context threshold ratio (default `0.85`) |
| `CHAMP_LLM_TIMEOUT_SECS`, `CHAMP_LLM_MAX_RETRIES` | LLM HTTP timeout (default `120`s) & retry count (default `3`) |
| `CHAMP_SHELL_TIMEOUT_SECS` | Shell command timeout (default `120`s) |
| `CHAMP_BOARD_FILE` | Override Kanban board JSON path |
| `CHAMP_SERVER_TOKEN` | Bearer token for `champ server` / `champ connect` |
| `CHAMP_USE_TS_CLI=1` | **Unsupported / rejected** on the native Rust binary (`cli-rs` exits with an error; legacy `champ-ts` removed in v3.0.0) |
| `JIRA_BASE_URL`, `JIRA_EMAIL`, `JIRA_API_TOKEN` | Jira search integration (`CONFLUENCE_*` for Confluence) |

---

## SSH Remote Development & System Dependencies

Launch Champ directly against an SSH remote workspace (requires OpenSSH `>= 8.4` and key-based / `ssh-agent` auth):

```bash
champ ssh://ops@prod-01:2222/etc/nginx
champ --workspace ssh://dev@host/app "check git status and recent nginx errors"
```

When targeting an `ssh://` workspace, the TUI automatically surfaces the Adaptive Cockpit Context Rail with live SSH RTT latency, remote branch, and OpenSSH client version, and routes file/search/git/shell (`!cmd`) operations over `ssh -T` under your local policy and approval rules.

`champ doctor` checks every local and remote SSH prerequisite and prints exact OS install remediation on failure:

| Dependency | Requirement | Install Guidance |
|------------|-------------|------------------|
| **Git** (`git`) | Required for repo tools, checkpoints, and `--worktree` teams | `sudo apt install git` / `brew install git` / `winget install Git.Git` |
| **OpenSSH** (`ssh`) | **`>= 8.4`** recommended for SSH Remote-SSH, modern host keys, & `champ connect` tunneling | `sudo apt install openssh-client` / `brew install openssh` |
| **Bubblewrap** (`bwrap`) | Linux OS shell sandboxing (mandatory when `CHAMP_REQUIRE_OS_ISOLATION=1`) | `sudo apt install bubblewrap` / `sudo dnf install bubblewrap` |
| **ripgrep** (`rg`) | Optional fast search helper (native `grep_search` also has built-in Rust fallback) | `sudo apt install ripgrep` / `brew install ripgrep` / `cargo install ripgrep` |
| **LSP binaries** | `rust-analyzer`, `pyright-langserver`, `typescript-language-server`, `gopls` | `rustup component add rust-analyzer`, `pipx install pyright`, `pnpm add -g typescript-language-server typescript`, `go install golang.org/x/tools/gopls@latest` |
| **OS Keyring** | `secret-tool` + D-Bus session (Linux), Keychain (macOS), Credential Manager (Windows) | `sudo apt install libsecret-tools gnome-keyring`; **over headless SSH**, use `--api-key-env` / `CHAMP_API_KEY` / `OPENAI_API_KEY` instead of desktop keyring |

---

## Migration from champ-ts

The native Rust `champ` binary handles the agent loop, Ratatui TUI/REPL/RPC, `champ setup`, `champ doctor`, providers, **`champ index --rebuild` / `--watch`**, MCP, LSP, plugins, teams, policy, review, and server workflows with **zero Node.js runtime dependency**.

| Milestone | What changes |
|-----------|----------------|
| **v2.22.x and earlier** | Optional global `champ-ts` via `CHAMP_INSTALL_TS=1` |
| **v3.0.0+ (shipped on `master`, latest `v3.1.0`)** | **No published `champ-ts`** — registry tarball is metadata-only; `install.sh` rejects `CHAMP_INSTALL_TS=1` and signed tarball installs ([#621](https://github.com/hellodk/champ/pull/621)) |
| **Git checkout dev** | `node dist/cli.js` remains for extension/CLI development only; not installed globally |

Upgrade: reinstall with `curl …/install.sh | bash` (or release asset). Remove stale global `champ-ts` if present. Node.js is required **only** for extension/webview development — not for the Rust CLI.

---

## Development

Node.js 20+ is for **extension and webview builds only**; end-user CLI testing uses the Rust binary (`cd cli-rs && cargo build --release --features tui`).

```bash
pnpm install
pnpm run watch              # extension + webview
pnpm run test:unit
pnpm run check-types && pnpm run lint
pnpm run compile

# Rust CLI tests & lints
cd cli-rs
cargo test --features tui
cargo test --no-default-features
cargo clippy --all-targets -- -D warnings
```

**Local headless CLI dev bundle (not published as `champ-ts` in v3):**

```bash
node esbuild.mjs --production
node dist/cli.js --version
```

Repo hygiene: local-only trees belong under [`deprecated/`](deprecated/README.md), not the repository root.

---

## License

MIT — see [LICENSE](LICENSE).
