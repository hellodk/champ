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
| TUI / REPL | Yes (Ratatui default on TTY; `CHAMP_USE_INK_TUI=1` or legacy `CHAMP_DISABLE_RUST_TUI=1` for Ink via `champ-ts`) | Yes (Ink) |
| `champ --rpc` | Yes (prompt, abort, state, session, model/mode, compact, MCP/LSP, tools, approve) | Yes |
| MCP client & server | Yes (stdio + HTTP + SSE gateway with SSRF guard + `champ mcp serve`) | Yes |
| LSP tools in agent loop | Yes (native stdio JSON-RPC manager + `champ lsp` CLI) | Yes |
| Provider wizard, indexing rebuild/watch | Yes (interactive `champ setup`, `doctor` embeddings check, `index --rebuild`/`--watch`) | Yes |
| Hooks, plugins, background jobs, subagents, server | Yes (`PreToolUse`/`PostToolUse`/session hooks, `.champ/plugins`, background jobs, `delegate_task`, `champ server`/`connect`) | Yes |
| `team run` | Yes (native) | Yes |
| VS Code extension | N/A | TS |

**Install (v3.0.0):** `curl …/install.sh` → Rust `champ` on PATH (no Node). `CHAMP_INSTALL_TS=1` and npm tarball global install **removed** ([#621](https://github.com/hellodk/champ/pull/621)). Dev checkout: `node dist/cli.js` after `esbuild.mjs`; extension bundle unchanged.

## TUI technology (today)

- **[Ink](https://github.com/vadimdemedes/ink) 3.2** (React 18) in `src/tui/` — `champ-ts` / `--tui` on Node
- **Rust default TUI:** **[ratatui](https://ratatui.rs/)** in `cli-rs/src/tui_app.rs` — native `champ` on a TTY (Ink via `CHAMP_USE_INK_TUI=1` + `champ-ts`)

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
| `team run` | Multi-agent orchestration | done (`team list/run/history/resume`) |

**Gate:** `cargo test -- --test-threads=1` in CI + local-ci (`cli-rs/`); TS fixture parity via `session.rs` + index manifest tests.

### Phase 2 — Enterprise headless (4–6 weeks)

| Item | Rust work | Status |
|------|-----------|--------|
| MCP client (stdio + SSE) | Single corp gateway URL | done (`mcp_client.rs`) |
| Policy + audit on every tool | `policy_cmd::evaluate` + `.champ/audit.jsonl` | done (tool/path/shell rules) |
| JSONL `--json` agent events | `agent/jsonl.rs` protocol v1 | done |
| `champ --rpc` | `rpc.rs` NDJSON port | done |

**Gate:** security review; no regression on `policy validate` (`cargo test -- --test-threads=1`).

### Phase 3 — Deprecate TS CLI binary (2 weeks)

| Item | Status |
|------|--------|
| Release notes: npm global → `champ-ts`; Rust `champ` primary | done (`CHANGELOG`, `package.json` `bin`) |
| `install.sh` Rust release only; rejects `CHAMP_INSTALL_TS=1` / tarball | done (v3.0.0) |
| No `ts_delegate` in `cli-rs` (`CHAMP_USE_TS_CLI` ignored; use `champ-ts`) | done ([#527](https://github.com/hellodk/champ/issues/527)) |
| CI release uploads static Rust archives per target | done (`.github/workflows/release.yml` `rust-binaries`) |
| Keep `src/cli.ts` / extension bundle | done (extension + `champ-ts` only) |

**Extension exception:** `dist/extension.js` remains TS until a VS Code–specific plan exists (out of scope for CLI deprecation).

### Phase 4 — Optional Rust TUI

| Item | Status |
|------|--------|
| ratatui shell on Rust agent loop (`tui_app.rs`) | done |
| Cargo `tui` feature (default on); disable UI with `CHAMP_DISABLE_RUST_TUI=1` | done |
| Ink TUI on `champ-ts` until UX parity review | done (documented) |

## Metrics for “done”

- [x] `pnpm run compile` not required for `champ` on PATH (release `install.sh`)
- [x] CI publishes static Rust binary per OS/arch (linux gnu + macOS arm64 in release matrix)
- [x] Quickstart / README: Rust install default; TS via `champ-ts` only
- [x] Extension still works (bundled TS runtime in VSIX; unchanged)

## Ownership

| Area | Lead component |
|------|----------------|
| Rust agent + tools | `cli-rs/` |
| Ink TUI + LSP (extension) | `src/` via `champ-ts` |
| Rust TUI preview | `cli-rs/src/tui_app.rs` |
| Packaging | `install.sh`, GitHub release workflow (update to Rust artifacts) |

## After Phase 4

Phases 0–4 above are complete on `feat/rust-phase2`. Remaining north-star work (native index rebuild/watch, headless LSP, release matrix, TUI parity, PR merge/CI) is tracked in **[plans/RUST_CLI_POST_DEPRECATION_PLAN.md](plans/RUST_CLI_POST_DEPRECATION_PLAN.md)**.

**Phase 5 — Removal (target v3.0.0)**

| Step | Action | Status |
|------|--------|--------|
| 5.1 | `champ-ts` npm bin + `postinstall` deprecation notice | **Done** (v2.22.x) |
| 5.2 | `install.sh` Rust-first; `CHAMP_INSTALL_TS=1` opt-in | **Done** |
| 5.3 | Remove `ts_delegate` / `CHAMP_USE_TS_CLI` from `cli-rs` | **Done** ([#527](https://github.com/hellodk/champ/issues/527)) |
| 5.4 | Retire Ink `src/tui/` from runtime; Ratatui-only default | **Done** — Ratatui default; Ink dev-only in local `dist/cli.js` build |
| 5.5 | npm tarball extension-only or stop publishing global CLI | **Done** — v3.0.0 metadata-only npm pack; `champ-ts` bin removed ([#525](https://github.com/hellodk/champ/issues/525)) |

Sequencing: **[plans/TS_SUNSET_UX_README_PLAN.md](plans/TS_SUNSET_UX_README_PLAN.md)** §7–8 (W-RAT → W-RUST R.5 → W-NPM Phase B).