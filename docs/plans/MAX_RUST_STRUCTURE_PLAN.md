# Plan: Max-Rust Repository Structure (`src/` & `cli-rs/src/`)

| Field | Value |
|-------|-------|
| **Status** | Deferred — documented for later execution |
| **Date** | 2026-12-26 |
| **Aligned with** | [DECISION_MAXIMUM_RUST.md](DECISION_MAXIMUM_RUST.md) (`decision-maximum-rust`, Accepted) |
| **Existing guardrail** | [mr4-loc-budget.test.ts](../../test/unit/extension/mr4-loc-budget.test.ts) |

---

## 1. Guiding Rule

> **Before organizing any folder in `src/`, ask: "Does VS Code *require* this to be in TypeScript?"**
>
> - **Yes** → Give it clean, small structure in `src/`.
> - **No** → Do not reorganize it. Freeze it, finish it in `cli-rs/`, and delete the TS copy.

Do **not** invest in a 12-domain Clean Architecture / Hexagonal / DDD rewrite of TypeScript `src/`. Under Maximum Rust, `cli-rs/` is the single authoritative runtime and TypeScript is shrinking to a thin VS Code host.

---

## 2. Current Snapshot (Verified 2026-12-26)

- **`src/`:** 382 files across 55 directories (including nested `__tests__`).
- **Largest TypeScript files:**
  - `src/extension.ts` — 5,590 lines (208,081 bytes)
  - `src/tui/app.tsx` — 4,014 lines *(Ink TUI, superseded by Ratatui)*
  - `src/cli.ts` — 3,123 lines *(TS CLI, deprecated on user paths)*
  - `src/agent/agent-controller.ts` — 2,513 lines
  - `src/config/config-loader.ts` — 1,731 lines
  - `src/tui/state.ts` — 1,674 lines *(Ink TUI)*
  - `src/ui/messages.ts` — 1,606 lines
  - `src/ui/chat-view-provider.ts` — 1,516 lines
- **MR-4 LOC budgets already in CI** (`test/unit/extension/mr4-loc-budget.test.ts`):
  - `EXTENSION_TS_LINE_BUDGET = 5590` (currently at ceiling)
  - `CHAT_VIEW_PROVIDER_LINE_BUDGET = 1525` (9 lines of headroom)
- **CLI isolation already enforced at build time:**
  - `esbuild.mjs` bundles `src/cli.ts` **without** `vscode` in `external`.
- **Runtime `vscode` imports outside `src/ui/` and `src/extension*.ts`:**
  - `src/agent/`: `context-agent.ts`, `auto-fix.ts`, `trigger-manager.ts`
  - `src/tools/`: `read-file.ts`, `edit-file.ts`, `create-file.ts`, `delete-file.ts`, `grep-search.ts`, `list-directory.ts`, `file-search.ts`, `apply-hunks.ts`
  - `src/mcp/mcp-registry.ts`, `src/mcp/secret-resolver.ts`, `src/application/activation-context.ts` are `import type` only (no runtime coupling).
- **`src/application/activation-context.ts`:**
  - 90-line string-keyed `Map<string, unknown>` service locator (`get<T>` / `require<T>`), currently only imported in `src/extension.ts`.
  - Keep `LifecycleManager` (`src/application/lifecycle.ts`) for ordered disposal; pass **typed dependencies explicitly** to extracted modules rather than expanding the string-keyed map.
- **`cli-rs/src/` (the permanent runtime) already has flat-root growth:**
  - 40+ `.rs` files in one directory, including `lsp_manager.rs` (158 KB), `provider_cmd.rs` (108 KB), `server.rs` (72 KB), `args.rs` (67 KB), `mcp_client.rs` (65 KB), `team_runner.rs` (65 KB), `update_cmd.rs` (62 KB), `config_cmd.rs` (61 KB), `remote_ssh.rs` (59 KB), `session.rs` (55 KB), `index_cmd.rs` (54 KB), `rpc.rs` (46 KB).

---

## 3. Target Structure

### Permanent TypeScript surface (`src/`)

```text
src/
├── extension.ts          # Thin entry point (activate / deactivate only)
├── host/                 # Job 1: VS Code-only glue
│   ├── commands/         #   Command handlers extracted from extension.ts
│   ├── providers/        #   Inline completion, tree/chat/code-action registrations
│   ├── workspace/        #   Checkpoints, composer, watchers, lifecycle disposal
│   └── lsp/              #   VS Code LSP bridge (vscode-lsp-tools.ts)
├── rpc/                  # Job 2: Talking to the Rust binary
│   ├── client.ts         #   champ --rpc process manager
│   ├── binary.ts         #   resolve-champ-binary.ts
│   ├── contract.ts       #   Shared request/event contract (from src/sdk/)
│   └── delegation/       #   rust-agent, rust-lsp, rust-mcp, native-index
├── ui/                   # Job 3: Webview & VS Code panels
│   └── ...               #   chat-view-provider, diff overlay, panels, bridge
└── (everything else)     # Frozen TS runtime — delete as Rust parity lands
```

### Permanent Rust surface (`cli-rs/src/`)

```text
cli-rs/src/
├── cmd/                  # CLI subcommands (args, setup, doctor, provider, config, board, review, update)
├── agent/                # Core loop, tools, team_runner, hooks, skills
├── rpc/                  # JSON-RPC server + protocol contract
├── integrations/         # lsp_manager, mcp_client, mcp_server, remote_ssh
├── storage/              # session, session_log, index_builder, index_search, audit_log
├── security/             # policy_cmd, allowlist, security, release_signing
└── tui/                  # Ratatui UI
```

---

## 4. Folder Disposition Matrix

| Area | Disposition | Action |
|------|-------------|--------|
| `src/tui/` | **Delete** | Verify no release/test dependency remains, then delete Ink TUI |
| `src/cli.ts`, `src/cli/` | **Freeze → Delete** | Dev-only; no new features; remove when TS sunset gate allows |
| `src/extension.ts`, `src/extension-*.ts` | **Decompose** | Extract commands, providers, and helpers into `src/host/`; ratchet LOC budget down |
| `src/extension/`, `src/sdk/` | **Consolidate** | Keep as the clean `src/rpc/` boundary (do not scatter into generic `adapters/`) |
| `src/ui/` | **Keep & trim** | Webview stays JS/Preact; ratchet `CHAT_VIEW_PROVIDER_LINE_BUDGET` down |
| `src/application/lifecycle.ts` | **Keep** | Use for ordered startup/disposal |
| `src/application/activation-context.ts` | **Do not expand** | Prefer explicit typed parameters over string-keyed service locator |
| `src/agent/`, `src/agent-manager/`, `src/config/`, `src/providers/`, `src/tools/`, `src/indexing/`, `src/retrieval/`, `src/server/`, `src/kanban/`, `src/policy/`, `src/safety/`, `src/skills/`, `src/memory/` | **Freeze** | Do not reorganize; migrate remaining gaps to `cli-rs/` and delete |
| `cli-rs/src/` | **Modularize** | Group the 40+ flat files into cohesive submodules before they grow further |

---

## 5. Execution Phases

1. **Phase 1 — Delete dead weight first**
   - Audit and remove `src/tui/` (Ink) once confirmed unused by release/CI paths.
   - Freeze `src/cli.ts` and `src/cli/`.
2. **Phase 2 — Shrink `src/extension.ts` into `src/host/` (one slice per PR)**
   - Fold in `extension-helpers.ts`, `extension-team-helpers.ts`, and `extension-utils.ts`.
   - Extract command handlers → `src/host/commands/`.
   - Extract provider registrations → `src/host/providers/`.
   - Lower `EXTENSION_TS_LINE_BUDGET` in `test/unit/extension/mr4-loc-budget.test.ts` in every PR.
3. **Phase 3 — Isolate the Rust boundary in `src/rpc/`**
   - Keep `champ --rpc` spawning, binary resolution, delegation shims, and SDK contract together.
   - New agent/tool/indexing behavior goes in `cli-rs/`, never `src/`.
4. **Phase 4 — Modularize `cli-rs/src/`**
   - Split the flat root into `cmd/`, `agent/`, `rpc/`, `integrations/`, `storage/`, `security/`, `tui/`.
   - Tackle the largest files first (`lsp_manager.rs`, `provider_cmd.rs`, `server.rs`).

---

## 6. Explicit Non-Goals

- No big-bang 382-file rename PR.
- No `domains/` / `adapters/` / `interfaces/` hexagonal layer over retiring TS code.
- No second DI framework or expanding the string-keyed `ActivationContext`.
- No refactoring of `src/tui/` or `src/cli.ts` prior to deletion.
