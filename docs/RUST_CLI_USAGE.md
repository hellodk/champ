# Using the Rust `champ` CLI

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

## Index status (read-only)

```bash
champ index              # same as --status: manifest + freshness under ~/.champ/index/
champ index --status
```

**`champ index --clear`** removes the persisted cache (native). **Rebuild** and **watch** still require **`champ-ts`** until [workstream A](plans/RUST_CLI_POST_DEPRECATION_PLAN.md#3-workstream-a--native-index-rebuild--watch) ships ([gap G2](plans/LOCAL_FIRST_GAPS_IMPLEMENTATION.md#3-workstream-a--native-index-rebuild--watch-p0)).

The Rust agent exposes **`codebase_search`** (loads TS-built `.idx` vectors when present + keyword fallback). Interim: `champ-ts index --rebuild` after install with `CHAMP_INSTALL_TS=1` or a full git build.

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

The **extension and Ink TUI** run on the TypeScript build (`champ-ts`). Native `champ` includes a **ratatui preview TUI** on a TTY (`champ` / `champ --tui`); set `CHAMP_DISABLE_RUST_TUI=1` to force Ink via `champ-ts`.

See also [LOCAL_CHAMP.md](LOCAL_CHAMP.md), [INSTALL.md](INSTALL.md).