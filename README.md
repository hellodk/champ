# Champ — AI Coding Agent for VS Code & Terminal

Open-source coding agent for **VS Code** and the **terminal (`champ` CLI)** — **security-first**, **local LLM by default**, task-aware **Smart Router**, and a **RAG** codebase index. Ships as a **native Rust** headless binary (no Node at runtime); the extension adds IDE integration, LSP tools, and the full indexer until native index rebuild lands.

```
User ─▶ VS Code / Rust CLI ─▶ Agent ─┬─▶ SmartRouter (coding / chat / embedding)
      (@Files @Codebase / Skills)     ├─▶ Policy + approval-gated tools + audit
                                     ├─▶ RAG index (vector + lexical search)
                                     └─▶ Teams / workflows / MCP
```

**Install:** [docs/INSTALL.md](docs/INSTALL.md) · **Gaps & roadmap:** [docs/plans/LOCAL_FIRST_GAPS_IMPLEMENTATION.md](docs/plans/LOCAL_FIRST_GAPS_IMPLEMENTATION.md)

---

## Index

- [Install](#install)
  - [Headless CLI (no VS Code)](#headless-cli-no-vs-code)
  - [VS Code Extension](#vs-code-extension)
- [Quick Start](#quick-start)
- [Features](#features)
  - [Providers & models](#providers--models)
  - [Agentic core](#agentic-core)
  - [Multi-agent & automation](#multi-agent--automation)
  - [RAG codebase index](#rag-codebase-index)
  - [Editor integrations](#editor-integrations)
  - [Safety](#safety)
  - [Observability](#observability)
- [Configuration](#configuration)
- [Useful Commands](#useful-commands)
- [Development](#development)
- [Documentation](#documentation)
- [License](#license)

---

## Install

### Headless CLI (no VS Code)

Champ ships as a **native Rust** CLI (`champ`) for terminals, CI, and air-gapped machines — **no Node.js required** for the default release install. See **[docs/INSTALL.md](docs/INSTALL.md)** for all paths (release, git, Rust-only, optional `champ-ts`).

**Linux / macOS (recommended):**

```bash
curl -fsSL https://raw.githubusercontent.com/hellodk/champ/master/install.sh | bash
```

**Download the installer from the latest GitHub Release asset instead:**

```bash
curl -fsSL https://github.com/hellodk/champ/releases/latest/download/install.sh | bash
```

The installer defaults to `~/.local` (`CHAMP_PREFIX` overrides it), downloads the **native Rust** `champ` binary for your OS/arch (no Node required), and is safe to re-run to upgrade. Optional legacy TypeScript (Ink TUI): `CHAMP_INSTALL_TS=1` with the same script installs `champ-ts` from the signed `champ-cli-<version>.tgz`.

**Restricted networks (git clone + build, no release download):**

Some environments block `curl | bash` or GitHub release downloads but still allow `git clone`. Clone the repository and run the install script from the checkout:

```bash
git clone https://github.com/hellodk/champ.git
cd champ
CHAMP_RUST_ONLY=1 ./scripts/install-from-git.sh   # cargo only — recommended for local-first
# or: ./scripts/install-from-git.sh                 # Rust + champ-ts (Node 20+, pnpm)
```

Use `CHAMP_GIT_URL=git@github.com:hellodk/champ.git` for SSH remotes, or `CHAMP_REF=v2.0.0` for a specific tag or branch (`CHAMP_PREFIX` overrides `~/.local`). Built-from-source installs skip release signature verification.

**Update an existing clone-based install:**

```bash
cd /path/to/champ
git pull --ff-only
CHAMP_RUST_ONLY=1 ./scripts/install-from-git.sh
```

Run the update from the same checkout that was used for installation. `--ff-only` refuses a divergent local branch instead of creating an implicit merge; resolve that divergence deliberately, then rerun the installer.

Add `~/.local/bin` to your shell profile if needed:

```bash
export PATH="$HOME/.local/bin:$PATH"
```

### Platform matrix (D1)

| Environment | Champ CLI | VS Code extension | Notes |
|-------------|-----------|-------------------|--------|
| Linux (glibc) | Supported | Supported | Primary CI target (`ubuntu-latest`) |
| Linux (WSL2) | Supported | Supported | Use the Windows VS Code + WSL extension workflow |
| macOS (arm64 / x64) | Supported | Supported | CI on `macos-latest` |
| Windows | Supported | Supported | PowerShell/cmd fallbacks in `ExecutionBackend`; CI on `windows-latest` |
| Alpine / musl | Best-effort | N/A | Use Docker or build from source; not in release matrix yet |
| Node.js | **Not required** for Rust `champ` | Bundled with VS Code 1.95+ | **20+** only for `champ-ts` / extension dev |

**From an existing local checkout (development):**

```bash
node esbuild.mjs --production              # builds dist/cli.js (standalone, vscode-free)
pnpm pack --pack-destination .             # creates champ-<version>.tgz (CLI payload only)
prefix="${CHAMP_PREFIX:-$HOME/.local}"
PATH="$prefix/bin:$PATH" pnpm add -g --global-dir "$prefix/pnpm-global" --global-bin-dir "$prefix/bin" ./champ-*.tgz
champ --version
```

### VS Code Extension

Install from a `.vsix` file or via the repo script:

```bash
code --install-extension champ-<version>.vsix
# or from a checkout:
scripts/champ install
```

Or build from source:

```bash
pnpm install
pnpm run compile
pnpm dlx @vscode/vsce package --no-dependencies
code --install-extension champ-<version>.vsix
```

---

## Quick Start

### Terminal CLI

1. **Recommended (Rust, no Node):** build and install the native CLI — see [docs/RUST_CLI_USAGE.md](docs/RUST_CLI_USAGE.md).
   ```bash
   cd cli-rs && cargo build --release && install -m 0755 target/release/champ ~/.local/bin/champ
   champ setup && champ doctor
   ```
2. **Legacy (Node):** `pnpm run compile` then `node dist/cli.js setup` — see [docs/DEPRECATE_TS_CLI.md](docs/DEPRECATE_TS_CLI.md).
3. Run a one-shot task, pipe stdin, or start the TUI (Rust ratatui preview, or `champ-ts` for Ink):
   ```bash
   champ "find all TODOs under src/ and summarize"
   echo "explain src/cli.ts" | champ
   champ                      # full-screen TUI (when stdin is a terminal)
   champ --repl               # line REPL instead of the TUI
   champ --json "summarize"   # structured JSONL events on stdout
   champ --rpc                # newline-delimited JSON-RPC server on stdin/stdout
   champ --sessions           # list stored workspace sessions
   champ --list-skills        # list built-in, user, and workspace skills
   champ doctor               # check runtime, providers, embeddings, git, browser & isolation
   ```

**Rust CLI (native, no Node at runtime):** standalone binary in [`cli-rs/`](cli-rs/) — `cargo build --release`. Local Ollama defaults, native agent, policy/config/Jira/Confluence tools. See [docs/LOCAL_CHAMP.md](docs/LOCAL_CHAMP.md). VS Code extension still uses the TS build; set `CHAMP_USE_TS_CLI=1` only to delegate to `dist/cli.js`.

Approvals prompt when a human is attached to the terminal. Non-interactive runs without `--permission-profile autonomous` (or `--yes`) deny approval-requiring actions; `-y` opts in to auto-approval. Model replies go to `stdout` and diagnostics go to `stderr`, so `champ "..." > plan.md` captures only the answer.

The CLI exposes the same 18 non-SSH built-in tools as the extension (`read_file`, `edit_file`, `apply_hunks`, `create_file`, `delete_file`, `list_directory`, `grep_search`, `file_search`, `run_terminal_cmd`, `run_tests`, `generate_diagram`, `generate_doc`, `browser`, `fetch_url`, `git`, `codebase_search`, `web_search`, `delegate_task`) plus MCP tools from `mcp.servers`. `web_search` reads its Brave key from `BRAVE_API_KEY` or the OS keyring entry `brave-search-api-key`.

### VS Code Extension

1. Open the **Champ** sidebar in VS Code.
2. Run **`Champ: Configure Provider`** (`Ctrl+Shift+P` / `Cmd+Shift+P`) or reuse endpoints already saved by `champ setup`.
3. Chat in **Agent**, **Ask**, **Manual**, **Plan**, or **Composer** mode. Destructive actions prompt before running unless `champ.permissionProfile: "autonomous"` or `champ.yoloMode` is enabled.

---

## Features

### Providers & models

**Default SKU (recommended):** **Ollama** on localhost for chat + coding, plus **one OpenAI-compatible** endpoint (vLLM, LM Studio, MLX) when you need a second local server. Cloud providers are opt-in — see [docs/LOCAL_CHAMP.md](docs/LOCAL_CHAMP.md).

- **Shared registry** — `champ setup` and VS Code share `~/.champ/providers.json`; secrets live in OS keyring / env (CLI) or `SecretStorage` (extension), never in YAML/JSON
- **Advanced provider kinds** — Anthropic, OpenAI, Gemini, llama.cpp, vLLM, and generic OpenAI-compatible adapters for teams that need them ([docs/CONFIG.md](docs/CONFIG.md))
- **Discovery & health** — `champ provider test` / `champ doctor` probe `/v1/models` or `/api/tags`
- **Smart Router** — routes `coding`, `chat`, `completion`, and **`embedding`** (RAG) separately; user rules, circuit breakers, and fallback chains; explain decisions in VS Code (`Champ: Explain Last Routing Decision`)

### Agentic core

- **Agent loop** with iteration caps, abort safety, staged atomic edits, and per-tool approval previews
- **Hallucination guard** — detects narrated-but-never-executed tool calls and enforces real tool invocation
- **Tool-call hardening** — arguments schema-validated before execution with corrective feedback
- **Resilience** — per-request HTTP timeouts, bounded exponential backoff honoring `Retry-After`, and workflow-wide retry budgets
- **Context management** — token-budgeted compaction with LLM summaries, repo-map grounding, and `@Terminal` output buffering

### Multi-agent & automation

- **Pipeline runner** (`planner → context → code → reviewer → validator`) and DAG orchestrator with conditional branching and dynamic routing
- **Agent Teams** — YAML-defined teams running in parallel dependency groups with shared memory, token budgets, pause/resume, checkpoints, and dynamic `SPAWN:` agents
- **Auto-fix loop** — LSP-diagnostics-driven fix iterations after edits
- **Test-driven fix loop** — runs your test suite and iterates until green

### RAG codebase index

- Language-aware AST chunking (TS/JS) plus sliding windows elsewhere
- HNSW vector search with a persisted, model-scoped embedding cache on disk
- File-watcher incremental reindexing and `codebase_search` / `@Codebase`

### Editor integrations

- **Sidebar chat** — rAF-batched streaming and lazy-loaded syntax highlighting
- **Inline ghost-text autocomplete** with stale-request cancellation
- **Hunk-level diff overlay** — accept/reject individual changes via CodeLens and gutter markers
- **@-context symbols** — `@Files`, `@Folders`, `@Code`, `@Codebase`, `@Web`, `@Git`, `@Docs`, `@Symbols`, `@Terminal`, `@GitBlame`, `@TestFor`, `@PR(123)`, `@Issue(456)`, `@MCP(server:uri)`
- **Skills & rules** — built-in skills (`/explain`, `/test`, `/refactor`, `/review`, `/commit`, `/doc`, `/fix`, `/optimize`) plus workspace/user skills (`.champ/skills/*.md`) and rules (`.champ/rules/*.md`) in both VS Code and the CLI

### Safety

- Command denylist sandbox (`rm -rf /`, `curl | bash`, `sudo`, …) and allowlist mode
- Secret scanner redacts credentials before they reach tool output; PII scanner on input
- PromptGuard screens user input and tool outputs for injection patterns
- Symlink-aware path-traversal guards on every file tool
- Hash-chained audit log with tamper verification
- Per-action approval prompts by default, operator `permissionProfile` floor (`read-only` / `supervised` / `autonomous`), optional `yoloMode`, enterprise policy rules (`champ policy`), and team safety modes (`safe`/`supervised`/`auto`)
- Optional OS-level command isolation (`CHAMP_REQUIRE_OS_ISOLATION=1` with Bubblewrap)

### Observability

- Bounded metrics buffers and authenticated Prometheus `/metrics` on the local API server
- Optional OTLP analytics export
- Hash-chained audit log (`Champ: Verify Audit Log`), timing-safe local API server (`Champ: Show API Server Info`), and `champ doctor` diagnostics

---

## Configuration

Provider endpoints are managed automatically via `champ setup` / `Champ: Configure Provider`; non-provider settings (`userRules`, `agent`, `indexing`, `mcp`, `routing`, `telemetry`) live in `~/.champ/config.yaml`.

| Layer             | Purpose                                                                                   | Location                                               |
| ----------------- | ----------------------------------------------------------------------------------------- | ------------------------------------------------------ |
| CLI flags         | Explicit per-run overrides (`--provider`, `--base-url`, `--model`, `--api-key`)           | Command line                                           |
| Workspace ref     | Optional non-secret endpoint/model pointer (`champ model use <id>/<model> --workspace`)   | `<repo>/.champ/provider.json`                          |
| Endpoint registry | Named endpoints, discovered models, task assignments (no secrets)                         | `~/.champ/providers.json`                              |
| User YAML         | Non-provider settings (`userRules`, `agent`, `mcp`, `indexing`) + legacy migration source | `~/.champ/config.yaml` (or `CHAMP_CONFIG`)             |
| Credentials       | Secrets kept out of JSON/YAML                                                             | OS keyring / env vars (CLI), `SecretStorage` (VS Code) |

Migrate an existing `~/.champ/config.yaml` provider block into the registry at any time:

```bash
champ config migrate --dry-run
champ config migrate
```

---

## Useful Commands

### CLI commands

| Command                                                  | Purpose                                               |
| -------------------------------------------------------- | ----------------------------------------------------- |
| `champ setup`                                            | Interactive endpoint setup + model discovery          |
| `champ provider list \| add \| edit <id> \| remove <id>` | Manage saved endpoints                                |
| `champ provider test <id> \| discover <id>`              | Test connectivity/latency or refresh models           |
| `champ provider onboard <url> [--api-key <key>]`         | Detect and save an endpoint                           |
| `champ models [refresh] [--details]`                     | List/refresh models with evidence, context and status |
| `champ model use <id>/<model> [--workspace]`             | Pin an exact endpoint/model globally or for a repo    |
| `champ model smart [--preference <p>]`                   | Clear the pin and keep SmartRoute in the current scope |
| `champ model scope <endpoint\|pool\|global> [id]`         | Select the eligible routing scope                     |
| `champ model pool add <name> <id,id,...>`                 | Create a selectable endpoint pool                     |
| `champ model failover <on\|off> [--max-attempts <n>]`     | Opt in to safe, bounded failover                      |
| `champ config show \| migrate [--dry-run]`               | Inspect redacted config or import legacy YAML         |
| `champ config set <key> <value> \| edit`                  | Edit a typed setting in place or open `$EDITOR`       |
| `champ doctor`                                           | Check runtime, providers, embeddings, git & isolation |
| `champ review list \| show \| accept \| reject <id>`     | Inspect and accept/reject recorded file edits         |
| `champ policy show \| validate`                          | Inspect and validate enterprise policy rules          |
| `champ index [--status \| --rebuild \| --clear \| --watch]` | Manage the workspace semantic RAG index            |
| `champ team list \| run \| history \| resume`            | List, run, inspect, and resume `.champ/teams/` DAGs   |
| `champ board list \| add \| move \| assign \| remove`    | Manage the local `.champ/board.json` Kanban board     |
| `champ browser check \| install`                         | Check WebDriver/CDP/Playwright adapter configuration  |
| `champ update [--check \| --force \| --ref <ref>]`       | Update the `champ` CLI installation from upstream git |

### VS Code commands

| Command                                                | Purpose                                    |
| ------------------------------------------------------ | ------------------------------------------ |
| `Champ: Configure Provider`                            | Guided provider setup wizard               |
| `Champ: Show Effective Config`                         | Active config and origin diagnostics       |
| `Champ: Index Workspace`                               | Rebuild / refresh RAG index                |
| `Champ: Rescan Models`                                 | Re-discover models on configured endpoints |
| `Champ: Explain Last Routing Decision`                 | Show the last canonical routing decision   |
| `Champ: Create Endpoint Pool`                          | Create a named endpoint pool               |
| `Champ: Select Routing Pool Scope`                     | Restrict routing to a pool                 |
| `Champ: Set API Key`                                   | Store cloud keys in `SecretStorage`        |
| `Champ: Save Checkpoint` / `Champ: Restore Checkpoint` | Snapshot & restore workspace state         |
| `Champ: Run Multi-Agent Workflow`                      | Multi-agent orchestration entry point      |
| `Champ: Verify Audit Log`                              | Validate audit hash chain                  |

---

## Development

```bash
pnpm install
pnpm run watch
pnpm run test:unit
pnpm run check-types && pnpm run lint
pnpm run compile
pnpm dlx @vscode/vsce package --no-dependencies
```

---

## Documentation

- [Installation (Rust-first)](docs/INSTALL.md)
- [Local Champ SKU](docs/LOCAL_CHAMP.md)
- [Security positioning](docs/SECURITY_POSITIONING.md)
- [Local-first gaps — implementation plan](docs/plans/LOCAL_FIRST_GAPS_IMPLEMENTATION.md)
- [Documentation Index](docs/README.md)
- [User Guide (CLI, Extension, Skills, Teams)](docs/USER_GUIDE.md)
- [Configuration & Model Guide](docs/CONFIG.md)
- [Tools Reference](docs/TOOLS_REFERENCE.md)
- [Enterprise Policy](docs/POLICY.md)
- [RPC SDK](docs/SDK.md)
- [Architecture Overview](docs/ARCHITECTURE.md)
- [Interfaces & System Prompts Reference](docs/REFERENCE.md)
- [Operations, Security & Publishing](docs/OPERATIONS.md)
- [Releasing](docs/RELEASING.md)
- [Examples & Sample Configs](examples/README.md)

---

## License

MIT — see [LICENSE](LICENSE).
