# Plan: deprecate the TypeScript CLI (`dist/cli.js`)

**Goal:** One shipped **`champ`** binary (Rust), no Node/npm/pnpm required at install or runtime for headless users. The VS Code extension may keep a bundled TS runtime internally until a separate milestone.

## Current state (after `rust-rewrite` + merge)

| Capability | Rust native | TS CLI / extension |
|------------|-------------|---------------------|
| Agent one-shot / stdin (+ `--session` replay) | Yes | Yes |
| setup, doctor, provider list/add/test/discover | Yes | Yes |
| index `--status` (read-only) | Yes | Yes |
| git_status / git_diff / git_log (agent tools) | Yes | Yes |
| config, policy, review, sessions, skills | Yes | Yes |
| board list/add, team list | Yes | Yes |
| write_file, edit_file, grep, docs, Jira/Confluence | Yes | Yes |
| TUI / REPL | No | Yes (Ink) |
| `champ --rpc` (core methods) | Yes (prompt, abort, state, list_tools, approve_tool) | Yes (full) |
| MCP servers | No | Yes |
| LSP tools in agent loop | No | Yes (headless pool + VS Code) |
| Full provider wizard, teams run, indexing build | No | Yes |
| VS Code extension | N/A | TS |

Escape hatch until cutover: `CHAMP_USE_TS_CLI=1` + `CHAMP_TS_CLI=dist/cli.js`.

## TUI technology (today)

The **terminal UI is not Rust**. It is:

- **[Ink](https://github.com/vadimdemedes/ink) 3.2** (React 18 components in `src/tui/`)
- Rendered by **Node** when you run `champ` / `champ --tui` from `dist/cli.js`
- Future Rust TUI candidate: **[ratatui](https://ratatui.rs/)** + tokio (not started; would be phase 4)

## Phases

### Phase 0 — Now (merged branches)

- [x] Rust binary default for headless installs ([RUST_CLI_USAGE.md](RUST_CLI_USAGE.md))
- [x] Document deprecation path (this file)
- [x] Merge `feat/lsp-tui-platform` into `rust-rewrite` (LSP + Tasks stay on TS path)

### Phase 1 — Parity for daily dev (8–12 weeks)

| Item | Rust work | Status |
|------|-----------|--------|
| Session replay / `--session` resume | JSONL + checkpoint summary system text | done |
| Index status + lexical/RAG read | manifest + `codebase_search` (vector cache + keyword) | done |
| Index `--clear` | Remove cache/manifest | done (`--rebuild`/`--watch` → `champ-ts`) |
| `provider` add/test/discover | HTTP only, Ollama + openai-compatible | done |
| `git` tool (diff, log) | `git` subprocess in agent | done |
| Board move/assign/remove | Kanban parity | done |
| Agent → review queue | `write_file`/`edit_file` → `reviews.json` | done |
| Checkpoints / review queue coupling | Session JSONL + review store formats | done (auto review on agent edits) |
| `team run` | Multi-agent orchestration | deferred → `champ-ts` / Phase 2 |

**Gate:** `cargo test -- --test-threads=1` in CI + local-ci (`cli-rs/`); TS fixture parity via `session.rs` + index manifest tests.

### Phase 2 — Enterprise headless (4–6 weeks)

| Item | Rust work | Status |
|------|-----------|--------|
| MCP client (stdio + SSE) | Single corp gateway URL | pending |
| Policy + audit on every tool | `policy_cmd::evaluate` + `.champ/audit.jsonl` | done (tool/path/shell rules) |
| JSONL `--json` agent events | `agent/jsonl.rs` protocol v1 | done |
| `champ --rpc` | `rpc.rs` NDJSON port | done (subset; no set_model/set_mode yet) |

**Gate:** security review; no regression on `policy validate` (`cargo test -- --test-threads=1`).

### Phase 3 — Deprecate TS CLI binary (2 weeks)

1. Release notes: TS `champ` npm global deprecated; Rust binary primary.
2. `install.sh` installs Rust `champ` only; optional `champ-ts` package for stragglers.
3. Remove `ts_delegate` default path; delete or archive `src/cli.ts` entry **only** after phase 2 gates pass.

**Extension exception:** `dist/extension.js` remains TS until a VS Code–specific plan exists (out of scope for CLI deprecation).

### Phase 4 — Optional Rust TUI

- ratatui shell reusing Rust agent loop
- Feature flag; Ink TUI maintained until parity UX review

## Metrics for “done”

- [ ] `pnpm run compile` not required for `champ` on PATH
- [ ] CI publishes one static binary per OS/arch
- [ ] Documented matrix: 0 TS CLI installs in quickstart
- [ ] Extension still works (bundled runtime or IPC to Rust daemon — TBD)

## Ownership

| Area | Lead component |
|------|----------------|
| Rust agent + tools | `cli-rs/` |
| LSP + MCP + Ink TUI | `src/` (TS until phase 3+) |
| Packaging | `install.sh`, GitHub release workflow (update to Rust artifacts) |