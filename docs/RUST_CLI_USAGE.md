# Using the Rust `champ` CLI

> **Consolidated Guide:** See **[../README.md](../README.md)** for the full unified User Guide & Reference.

## Install

See **[INSTALL.md](INSTALL.md)** for release (`curl | bash`), git (`CHAMP_RUST_ONLY=1`), and optional `champ-ts`.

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

Do **not** put `dist/cli.js` on your PATH as `champ` unless you intentionally use the legacy stack (`CHAMP_USE_TS_CLI=1`).

## Rust vs TypeScript on the same machine

After `./scripts/install-from-git.sh` with `cli-rs/` present:

| Command | Runtime | Use for |
|--------|---------|---------|
| `champ` | Rust binary (`ELF`) | Headless agent, `config`, `doctor`, policy, native tools |
| `champ-ts` | Node → `dist/cli.js` | Ink TUI, MCP, full LSP agent stack, REPL |

Quick checks:

```bash
file "$(command -v champ)"      # ELF … executable
file "$(command -v champ-ts)"   # script / Node wrapper
champ --help | head -5          # mentions "native Rust binary"
champ-ts --help | head -5       # full TS command surface
```

Dev checkout without install scripts:

```bash
cli-rs/target/release/champ …     # Rust
node dist/cli.js …              # TypeScript (after pnpm run compile)
```

Rust can delegate unsupported work to TS when you set `CHAMP_USE_TS_CLI=1` and `CHAMP_TS_CLI` points at `dist/cli.js`.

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

In the TUI:
- `/logs` opens the diagnostic log viewer.
- `/queue` inspects queued prompts submitted while a turn is busy; `/queue clear` clears them.
- `/endpoints` opens the endpoint management modal (edit, toggle, clear credential, delete).

**`champ index --clear`**, **`--rebuild`**, and **`--watch`** are native (no Node). Use them after `champ setup` points the **embedding** task at a model such as `nomic-embed-text` on Ollama.

The Rust agent exposes **`codebase_search`** (persisted `.idx` vectors + keyword fallback). Optional: legacy `champ-ts index` when you also install the TypeScript stack (`CHAMP_INSTALL_TS=1`).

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

## VS Code + full TUI

The **extension and legacy Ink TUI** run on the TypeScript build (`champ-ts`). Native `champ` uses the **Ratatui TUI** by default on a TTY (`champ` / `champ --tui`). Set `CHAMP_USE_TS_CLI=1` (or run `champ-ts`) to fall back to the legacy TypeScript CLI.

### TUI clipboard & mouse controls
- `/copy` — copy the last assistant response via OSC 52 (works locally and over SSH).
- `/copy code` — copy the last fenced code block from the last assistant response.
- `y` / `c` — copy output inside Expanded Tool details (`Ctrl+E`) or `/logs`.
- `/mouse on|off` (or `Alt+M`, or `CHAMP_TUI_MOUSE=0` at startup) — toggle mouse capture so native terminal drag-selection works without holding Shift/Option.

See also [LOCAL_CHAMP.md](LOCAL_CHAMP.md), [INSTALL.md](INSTALL.md), [SANDBOX.md](SANDBOX.md).