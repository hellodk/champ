# Champ

[![CI](https://github.com/hellodk/champ/actions/workflows/ci.yml/badge.svg)](https://github.com/hellodk/champ/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/github/license/hellodk/champ)](LICENSE)
[![Release](https://img.shields.io/github/v/release/hellodk/champ)](https://github.com/hellodk/champ/releases/latest)

**Security-first coding agent** for the **terminal** and **VS Code** — local LLM by default (Ollama), task-aware routing, hybrid RAG index, policy-gated tools, and audit.

```
You ──▶ champ (Rust) / VS Code ──▶ Agent ─┬─▶ SmartRouter (coding · chat · embedding)
                                         ├─▶ Policy · approvals · audit trail
                                         ├─▶ RAG index (vector + lexical)
                                         └─▶ Teams · MCP · LSP
```

**Install:** [docs/INSTALL.md](docs/INSTALL.md) · **Terminal roadmap:** [docs/plans/NATIVE_TERMINAL_AGENT_PLAN.md](docs/plans/NATIVE_TERMINAL_AGENT_PLAN.md) · **Local-first gaps:** [docs/plans/LOCAL_FIRST_GAPS_IMPLEMENTATION.md](docs/plans/LOCAL_FIRST_GAPS_IMPLEMENTATION.md)

---

## Index

- [Why Champ](#why-champ)
- [Install](#install)
- [Quick start](#quick-start)
- [Platforms](#platforms)
- [Features](#features)
- [Configuration](#configuration)
- [Commands](#commands)
- [Development](#development)
- [Documentation](#documentation)
- [License](#license)

---

## Why Champ

| Concern | What you get |
|--------|----------------|
| **Local-first** | Ollama + one OpenAI-compatible slot as the default SKU — no cloud required |
| **Trust** | Readable approval previews (diff, shell, paths), enterprise policy, hash-chained audit |
| **Terminal-native** | Single **Rust** `champ` binary — native Ratatui TUI by default; no Node on PATH for releases |
| **IDE depth** | VS Code sidebar, inline completions, hunk diffs, LSP tools, full indexer UX |
| **Intelligence** | Hybrid `codebase_search`, headless LSP in the CLI, Smart Router with explainability |

Legacy Ink TUI (`champ-ts`) remains available via `CHAMP_USE_INK_TUI=1` — see [docs/DEPRECATE_TS_CLI.md](docs/DEPRECATE_TS_CLI.md).

---

## Install

Full matrix: **[docs/INSTALL.md](docs/INSTALL.md)**.

### Headless CLI (recommended)

**Linux / macOS:**

```bash
curl -fsSL https://github.com/hellodk/champ/releases/latest/download/install.sh | bash
```

Or from this repository’s `install.sh` / `scripts/install.sh` (kept in sync in CI).

Defaults to `~/.local/bin` (`CHAMP_PREFIX` overrides). Downloads the **native Rust** binary for your OS/arch. Optional TypeScript Ink stack: `CHAMP_INSTALL_TS=1` with the same installer.

**Windows (PowerShell):**

```powershell
# See scripts/install.ps1 — downloads release tarball for x86_64-pc-windows-msvc
irm https://raw.githubusercontent.com/hellodk/champ/master/scripts/install.ps1 | iex
```

### Restricted networks (git clone)

When release downloads or `curl | bash` are blocked but `git clone` works:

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

Add `~/.local/bin` (or your `CHAMP_PREFIX/bin`) to `PATH`.

### VS Code extension

```bash
scripts/champ install          # latest release VSIX
# or build from source:
pnpm install && pnpm run compile && pnpm dlx @vscode/vsce package --no-dependencies
code --install-extension champ-<version>.vsix
```

---

## Quick start

### Terminal

```bash
champ setup --yes --ollama   # quick local defaults (interactive: champ setup)
champ doctor                 # LLM, embeddings, index, isolation
champ                        # native TUI on a TTY
champ "summarize src/agent"  # one-shot task
champ --rpc                  # JSON-RPC for automation
champ routing explain       # last routing decision
champ sessions export --redact <id>
```

Build from source: `cd cli-rs && cargo build --release --features tui` → `target/release/champ`. Details: [docs/RUST_CLI_USAGE.md](docs/RUST_CLI_USAGE.md).

Approvals apply in supervised mode; use `--yes` or `--permission-profile autonomous` only when you accept auto-approval. Model output goes to **stdout**; diagnostics to **stderr**.

### VS Code

1. Open the **Champ** sidebar.
2. Run **Champ: Configure Provider** (or reuse endpoints from `champ setup`).
3. Chat in Agent, Ask, Plan, or Composer mode.

---

## Platforms

| Environment | `champ` CLI | VS Code | Notes |
|-------------|------------|---------|--------|
| Linux (glibc) | ✅ | ✅ | Primary CI |
| macOS (arm64 / x64) | ✅ | ✅ | Release + CI |
| Windows (MSVC) | ✅ | ✅ | `scripts/install.ps1`; CI on `windows-latest` |
| WSL2 | ✅ | ✅ | VS Code remote workflow |
| Alpine / musl | best-effort | — | build from source |
| Node.js | **not required** for Rust `champ` | bundled with VS Code 1.95+ | Node 20+ for `champ-ts` / extension dev only |

---

## Features

### Providers & routing

- Shared registry: `~/.champ/providers.json` (CLI + extension); secrets in OS keyring / env
- **Smart Router** — separate paths for coding, chat, completion, embedding
- `champ provider` / **Champ: Explain Last Routing Decision** for transparency

### Agent & tools

- Iteration caps, abort safety, staged edits, tool argument validation
- 18+ built-in tools (files, shell, git, search, browser, delegate, tests, …) plus MCP
- Native **index** rebuild/watch and `codebase_search` in the Rust CLI

### Safety

- Denylist sandbox, optional Bubblewrap (`CHAMP_REQUIRE_OS_ISOLATION=1`)
- PromptGuard, PII/secret scanners, symlink-safe file tools
- Policy profiles (`read-only` / `supervised` / `autonomous`) and `champ policy`

### Editor (extension)

- Streaming chat, ghost-text completion, hunk-level apply
- `@` context symbols, skills, rules, multi-agent teams, checkpoints

---

## Configuration

| Layer | Location |
|-------|----------|
| Endpoint registry | `~/.champ/providers.json` |
| User settings | `~/.champ/config.yaml` |
| Workspace model pin | `.champ/provider.json` |
| Policy | `.champ/policy.json` (workspace) + user rules |

```bash
champ config migrate --dry-run && champ config migrate
```

See [docs/CONFIG.md](docs/CONFIG.md).

---

## Commands

| Area | Examples |
|------|----------|
| Setup | `champ setup`, `champ doctor`, `champ provider list` |
| Index | `champ index --status`, `--rebuild`, `--watch` |
| Sessions | `champ --sessions`, `champ sessions export --redact <id>`, `champ sessions prune` |
| Policy / review | `champ policy show`, `champ review list` |
| Teams / board | `champ team run`, `champ board list` |

VS Code command palette: **Champ:*** — see [docs/USER_GUIDE.md](docs/USER_GUIDE.md).

---

## Development

```bash
pnpm install
pnpm run watch              # extension + webview
pnpm run test:unit
pnpm run check-types && pnpm run lint
pnpm run compile

cd cli-rs && cargo test --features tui
```

**Headless CLI from a dev checkout** (legacy npm global install of the TS bundle):

```bash
node esbuild.mjs --production
pnpm pack --pack-destination .
prefix="${CHAMP_PREFIX:-$HOME/.local}"
PATH="$prefix/bin:$PATH" pnpm add -g --global-dir "$prefix/pnpm-global" --global-bin-dir "$prefix/bin" ./champ-*.tgz
champ --version
```

Repo hygiene: local-only trees belong under [`deprecated/`](deprecated/README.md), not the repository root.

---

## Documentation

- [Installation](docs/INSTALL.md) · [Rust CLI](docs/RUST_CLI_USAGE.md) · [User guide](docs/USER_GUIDE.md)
- [Configuration](docs/CONFIG.md) · [Tools](docs/TOOLS_REFERENCE.md) · [Policy](docs/POLICY.md)
- [Architecture](docs/ARCHITECTURE.md) · [Security positioning](docs/SECURITY_POSITIONING.md)
- [Operations & release](docs/OPERATIONS.md) · [Docs index](docs/README.md)

---

## License

MIT — see [LICENSE](LICENSE).