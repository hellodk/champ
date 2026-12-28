# Using the Rust `champ` CLI

> **Consolidated Guide:** See **[../README.md](../README.md)** for the full unified User Guide & Reference.

## Install

See **[INSTALL.md](INSTALL.md)** for release (`curl | bash`) and git (`CHAMP_RUST_ONLY=1` or dev checkout).

Quick manual build:

```bash
cd cli-rs
cargo build --release
install -m 0755 target/release/champ ~/.local/bin/champ
```

Verify:

```bash
champ --version
which champ   # should point at the Rust binary, not node
```

Do **not** put `dist/cli.js` on your PATH as `champ`. Native `champ` is the sole CLI binary in v3.0.0+ and **rejects `CHAMP_USE_TS_CLI=1`**.

## Native `champ` vs dev-only `dist/cli.js`

In v3.0.0+, global `champ-ts` is no longer published or installed:

| Command | Runtime | Use for |
|--------|---------|---------|
| `champ` | Rust binary (`ELF` / Mach-O / PE) | Headless agent, Ratatui TUI, `config`, `doctor`, policy, MCP, LSP, index, native tools |
| `node dist/cli.js` | Node (git checkout dev only) | Extension/CLI development only — not installed globally |

Quick checks:

```bash
file "$(command -v champ)"      # native executable
champ --help | head -5          # mentions "native Rust binary"
```

Dev checkout without install scripts:

```bash
cli-rs/target/release/champ …     # Rust (installed/release CLI)
node dist/cli.js …                # TypeScript (dev only, after pnpm run compile)
```

`CHAMP_USE_TS_CLI=1` is **no longer supported** on the native Rust binary and exits with an error.

## First run (local, supervised)

```bash
cd /path/to/your/repo
champ setup          # writes ~/.champ/config.yaml + providers.json (Ollama defaults)
champ doctor         # config + LLM endpoint check
champ provider list
```

Start Ollama (or vLLM with OpenAI-compatible `/v1/chat/completions`) before agent tasks.

## Agent (one-shot)

```bash
champ "summarize docs/ARCHITECTURE.md"
champ --session my-feature "refactor the auth module tests"
champ --yes "run cargo test in cli-rs"    # allows run_terminal_cmd
echo "list TODOs in src" | champ -
champ - < prompt.txt
```

Permission profiles (config or flags):

| Profile | Effect |
|---------|--------|
| `read-only` | No write_file / edit_file / shell |
| `supervised` (default) | Shell needs `--yes` in native CLI |
| `autonomous` | `--permission-profile autonomous` or `--yes` |

## Index & semantic search

```bash
champ index              # same as --status: manifest + freshness under ~/.champ/index/
champ index --status
champ index --rebuild    # embed workspace (Ollama / OpenAI-compatible embeddings route)
champ index --watch      # rebuild when content hashes change
```

## Troubleshooting logs & post-edit verification

```bash
champ logs --tail 50          # read recent diagnostic log lines (~/.champ/logs/champ.log)
champ logs --clear            # remove diagnostic log files
CHAMP_LOG_LEVEL=debug champ   # enable verbose logging (error|warn|info|debug)
CHAMP_VERIFY_AFTER_EDIT=1 champ  # opt-in automatic post-edit check (cargo/npm/pytest or custom cmd)
```

In the TUI (press `Ctrl+P` to open the Action Palette — the primary navigation path):
- **Manage Models** (directly in `Ctrl+P`, inside `/model`, or `/endpoints` → `m`) opens the endpoint model catalogue with:
  - `/` search/filter by model ID or capability tag
  - `a` add model ID (with non-blocking endpoint verification check)
  - `e` / `Enter` rename model ID (updates active task assignments)
  - `c` edit comma-separated capability metadata tags (e.g. `chat, tools, vision`)
  - `w` edit or clear `contextWindow` metadata (tokens, e.g. `32768`)
  - `v` verify the selected model against endpoint discovery
  - `s` set active model
  - `d` / `Delete` remove model (guards against removing the currently active model)
- `/endpoints` opens the endpoint management modal (edit, toggle, manage models, clear credential, delete).
- `/logs` opens the diagnostic log viewer.
- `/queue` inspects queued prompts submitted while a turn is busy; `/queue clear` clears them.

CLI model selection & catalogue commands:

```bash
champ models [refresh] [--endpoint <id>] [--details]
champ model use <endpoint-id>/<model-id> [--workspace]
champ model assign <task> <endpoint-id>/<model-id>
champ model smart [--preference <p>]
champ model scope <endpoint|pool|global> [id]
champ model pool add <name> <id,id,...>
champ model failover <on|off> [--max-attempts <n>]
```

**`champ index --clear`**, **`--rebuild`**, and **`--watch`** are native (no Node). Use them after `champ setup` points the **embedding** task at a model such as `nomic-embed-text` on Ollama.

The Rust agent exposes **`codebase_search`** (persisted `.idx` vectors + keyword fallback). Use native `champ index --rebuild` / `--watch` — no `champ-ts` required.

```bash
champ board move t_1 in_progress
champ board assign t_1 alice
```

## Workspace data (compatible with TS)

| Path | Purpose |
|------|---------|
| `.champ/sessions/*.jsonl` | Session logs (`--session`, `champ --sessions`) |
| `.champ/board.json` | Kanban (`champ board list\|add`) |
| `.champ/teams/*.yaml` | `champ team list` |
| `.champ/policy.json` | `champ policy show\|validate` |

## Integrations

```bash
export JIRA_BASE_URL=https://your.atlassian.net
export JIRA_EMAIL=you@company.com
export JIRA_API_TOKEN=...
champ "search Jira for open bugs in project FOO"
```

Confluence: `CONFLUENCE_BASE_URL`, `CONFLUENCE_EMAIL`, `CONFLUENCE_API_TOKEN`.

## VS Code + TUI

Native `champ` uses the **Ratatui TUI** by default on a TTY (`champ` / `champ --tui`). The VS Code extension defaults to the native Rust RPC agent (`champ.experimental.rustAgent: true`); setting it to `false` selects the legacy TypeScript loop during transition. The legacy global `champ-ts` CLI and `CHAMP_USE_TS_CLI=1` delegation were retired in **v3.0.0**.

### TUI clipboard & mouse controls
- `/copy` — copy the last assistant response via OSC 52 (works locally and over SSH).
- `/copy code` — copy the last fenced code block from the last assistant response.
- `y` / `c` — copy output inside Expanded Tool details (`Ctrl+E`) or `/logs`.
- `/mouse on|off` (or `Alt+M`, or `CHAMP_TUI_MOUSE=0` at startup) — toggle mouse capture so native terminal drag-selection works without holding Shift/Option.

See also [LOCAL_CHAMP.md](LOCAL_CHAMP.md), [INSTALL.md](INSTALL.md), [SANDBOX.md](SANDBOX.md).