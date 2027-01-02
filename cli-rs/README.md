# champ Rust CLI

Standalone `champ` binary — **no Node/npm/pnpm at runtime**.

## Build

```bash
cd cli-rs
cargo build --release
# cli-rs/target/release/champ
```

## Quick start (local, security-first)

```bash
./target/release/champ setup
./target/release/champ doctor
./target/release/champ "search docs for routing and summarize"
```

Requires a running **OpenAI-compatible** local server (default Ollama `http://127.0.0.1:11434`).

## Native commands

| Area | Commands |
|------|----------|
| Agent | one-shot task, piped stdin (`champ -`) |
| Config / policy | `config *`, `policy show\|validate` |
| Workspace | `sessions`, `--list-skills`, `review *` |
| Providers | `setup`, `doctor`, `provider list\|add\|test\|discover` |
| Index | `index --status\|--rebuild\|--watch\|--clear`, `index search <query>` (hybrid vector + SQLite FTS5) |
| Agent tools | read/search/docs, Jira/Confluence, `git_status` / `git_diff` / `git_log` |

## Tests

```bash
cargo test -- --test-threads=1   # env-isolated tests share CHAMP_HOME
```

## Integrations (optional env)

- **Jira** — `JIRA_BASE_URL`, `JIRA_EMAIL`, `JIRA_API_TOKEN`
- **Confluence** — `CONFLUENCE_BASE_URL`, `CONFLUENCE_EMAIL`, `CONFLUENCE_API_TOKEN`

## Migration from TypeScript CLI

If you still need Ink TUI or Playwright from the TypeScript stack, run **`champ-ts`** (install with `CHAMP_INSTALL_TS=1` via `install.sh`). The native `champ` binary does not re-exec Node.

## Docs

[docs/LOCAL_CHAMP.md](../docs/LOCAL_CHAMP.md) — positioning, policy, Atlassian, single-binary install.