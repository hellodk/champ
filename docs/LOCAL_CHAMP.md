# Local Champ (security-first, single binary)

Champ’s **native Rust CLI** (`cli-rs/target/release/champ`) is the standalone path:
no Node, npm, or pnpm at runtime.

**Install:** [INSTALL.md](INSTALL.md) (release curl, or `CHAMP_RUST_ONLY=1 ./scripts/install-from-git.sh`).

**Roadmap gaps** (narrow provider UI in product, Rust TUI polish): [plans/LOCAL_FIRST_GAPS_IMPLEMENTATION.md](plans/LOCAL_FIRST_GAPS_IMPLEMENTATION.md).

## Defaults

First run of `champ setup` writes:

- `~/.champ/config.yaml` — Ollama on `127.0.0.1:11434`, **supervised** permission profile, **indexing enabled** with `nomic-embed-text`
- `~/.champ/providers.json` — single local endpoint assignment

Cloud providers are not part of the default SKU. Add them only if you opt in.

## Agent (native)

One-shot and piped stdin use the Rust agent loop against an **OpenAI-compatible** local server (Ollama, vLLM, etc.):

```bash
champ "summarize docs/ARCHITECTURE.md and list open risks"
echo "find TODOs in src" | champ -
champ --yes "run unit tests"   # allows supervised shell tool
```

Built-in tools (native):

| Tool | Purpose |
|------|---------|
| `read_file`, `list_directory`, `grep_search` | Repo navigation (workspace-jailed) |
| `search_docs`, `architecture_overview` | Architecture / design / rules search |
| `jira_search`, `confluence_search` | Atlassian (env credentials, optional) |
| `run_terminal_cmd` | Shell with denylist patterns; needs `--yes` or autonomous profile |

### Jira / Confluence

Set environment variables (never commit tokens):

```bash
export JIRA_BASE_URL=https://your-org.atlassian.net
export JIRA_EMAIL=you@company.com
export JIRA_API_TOKEN=...
export CONFLUENCE_BASE_URL=https://your-org.atlassian.net
export CONFLUENCE_EMAIL=you@company.com
export CONFLUENCE_API_TOKEN=...
```

For air-gapped or multi-tool setups, use an **MCP gateway** in the VS Code / TS CLI path — see [examples/mcp-gateways.md](../examples/mcp-gateways.md).

## Policy & audit

Native commands: `champ policy show|validate`, `champ config doctor`, permission profiles via config (`read-only` / `supervised` / `autonomous`). Layered policy files match [POLICY.md](POLICY.md).

## Build one binary

```bash
cd cli-rs && cargo build --release
# ~/.local/bin/champ — copy target/release/champ
```

Optional: `CHAMP_USE_TS_CLI=1` and `CHAMP_TS_CLI=/path/to/dist/cli.js` only for legacy TS behavior during migration.

## VS Code extension

The extension still uses the TypeScript runtime for full TUI, MCP lifecycle, and LSP-rich IDE integration. The Rust binary targets **headless, local, policy-governed** development and CI.

Full usage guide: [RUST_CLI_USAGE.md](RUST_CLI_USAGE.md). Security comparison: [SECURITY_POSITIONING.md](SECURITY_POSITIONING.md). TS sunset: [DEPRECATE_TS_CLI.md](DEPRECATE_TS_CLI.md).