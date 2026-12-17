# Using the Rust `champ` CLI

## Install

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

The **extension and Ink TUI** still run on the TypeScript build (`pnpm run compile`). Use Rust for headless/CI/local agent; use VS Code or `CHAMP_USE_TS_CLI=1` when you need the full 18-tool + MCP + LSP TUI.

See also [LOCAL_CHAMP.md](LOCAL_CHAMP.md).