# Champ Engineering Roadmap

Authoritative engineering roadmap and quality gates for **Champ** (`package.json` `2.10.5+`).

The historical Phase 0 CLI audit (`champ 2.0.2`) is archived at [docs/archive/IMPLEMENTATION_PLAN_PHASE0_2.0.2.md](archive/IMPLEMENTATION_PLAN_PHASE0_2.0.2.md).

---

## 1. Current Baseline & CI Gates

Every pull request to `master` must pass all required checks in `.github/workflows/ci.yml`:

| Gate | Command | Scope / Platforms |
|---|---|---|
| Lint | `pnpm run lint` | `src/` and `test/` (`ubuntu-latest`) |
| Type Check | `pnpm run check-types` | `tsc --noEmit` (`ubuntu-latest`) |
| Unit Tests | `pnpm run build:webview && pnpm run test:unit` | `ubuntu-latest`, `macos-latest`, `windows-latest` |
| Integration Tests | `pnpm run test:integration` | `ubuntu-latest` |
| E2E Tests | `pnpm run test:e2e` | `ubuntu-latest`, `macos-latest` |
| Supply Chain | `pnpm install --frozen-lockfile && pnpm audit --audit-level=critical` | `ubuntu-latest` |

### Engineering Process Requirements

1. **Acceptance criteria required before implementation**: Every new feature or remediation item must have explicit, testable acceptance criteria and named regression/E2E test gates before code is merged.
2. **Single source of truth**: `package.json` owns version; `webview-ui/src/` owns compiled TypeScript/Preact webview logic (`webview-ui/dist/` is generated via `pnpm run build:webview` and guarded by `test/unit/webview/build-sync.test.ts`).
3. **Hermetic tests**: CLI tests must isolate `~/.champ` via `CHAMP_HOME` and mock network boundaries deterministically.

---

## 2. Completed Work (v2.1.0 – v2.10.5)

- **Headless CLI & TUI**: Standalone `dist/cli.js` (`champ`), Ink full-screen TUI, line REPL, append-only JSONL `SessionLog`, `--json` structured events, `--rpc` JSON-RPC protocol + `src/sdk/index.ts`, `champ index` content-addressed RAG management, `champ team`, `champ board`, `champ policy`, `champ doctor`, and signed CLI updates (`champ update`).
- **Unified Provider Registry & Routing**: `~/.champ/providers.json`, OS keyring / `SecretStorage` credential isolation, `SmartRouter` scoped routing & bounded failover, and `EndpointRegistry` onboarding.
- **Security & Runtime Hardening**: Symlink-aware path containment, `PromptGuard`, `SecretScanner`, `PiiScanner`, hash-chained `AuditLog`, `ExecutionBackend` (Bubblewrap OS isolation + `CHAMP_REQUIRE_OS_ISOLATION=1`), W3C WebDriver default browser protocol with `url-guard` SSRF checks, and atomic two-stage GitHub releases.

---

## 3. Active Work (Issue #322)

- **Endpoint Redirect Validation (P1)**: `fetchJson()` in `src/config/endpoint-onboarding.ts` re-validates every HTTP redirect target with `validateEndpointUrl()`, strips credentials on cross-origin hops, and caps response body reads.
- **oMLX HTTP 507 & KV/Context Handling**: `OpenAICompatibleProvider` surfaces 507 on `/chat/completions` and `/completions` as a model memory-admission failure, classifies `507` as `"memory_admission"` (preventing silent model downgrade), and reads `context_length`/`max_model_len` from `/v1/models`.
- **TUI UX & Config Completeness**: Consolidates 11 top-level tabs into 4 primary destinations (`Chat`, `Sessions`, `Review`, `Settings`) with sub-views, and exposes all 17 `CONFIG_KEYS` (removing `.slice(0, 12)` truncation).
- **5-Step CLI Setup Verification**: `champ setup` runs and reports connection, model discovery, small inference probe, optional tool-calling probe, and explicit readiness status.
- **Webview Ownership & Parity**: Migrates `bash-run-button.ts` into `webview-ui/dist/components.js` (`window.ChampPanels`), removes the duplicate implementation in `webview-ui/static/main.js`, documents boundaries in `webview-ui/README.md`, and enforces parity in `test/unit/webview/build-sync.test.ts`.
- **Targeted Hardening**: Fixes UTF-8 byte truncation and `compact()` `seq` monotonicity in `SessionLog`; wires `StagedEdits` into headless `create_file`/`delete_file`; disposes `headlessMcpRegistry` on CLI exit and fixes `MCPSSEConnection` reconnect leak; prevents `TeamRunner` retry waste on abort; clears persisted index cleanly when deleting the last indexed file; checks post-navigation landed URLs in WebDriver/CDP adapters; adds Windows destructive command guards and `.cmd` shim update handling.

---

## 4. Outstanding Roadmap

| Priority | Area | Work & Acceptance Criteria |
|---|---|---|
| **P1** | Browser DNS rebinding | Add IP-pinning / DNS resolver rules (`--host-resolver-rules` or IP-pinned `route.fulfill`) for Playwright and document driver-side network isolation for WebDriver/CDP. |
| **P1** | Parallel TeamRunner runtime locking | Integrate `OwnershipRegistry` and per-agent `StagedEdits` conflict detection into `TeamRunner` (including dynamic `SPAWN` agents and VS Code team runs). |
| **P1** | Checkpoint dirty-buffer safety | Check VS Code `textDocuments` (`isDirty`) and post-checkpoint file hashes before `CheckpointManager.restore()` / `CliCheckpointManager.restore()` overwrites user edits unless `--force` is passed. |
| **P2** | Native Windows terminal shell & CI | Support `powershell`/`cmd` fallback in `ExecutionBackend` when `bash` is absent and enable Windows integration/E2E CI coverage. |
| **P2** | Incremental webview migration | Move remaining `webview-ui/static/main.js` DOM panels (message edit, tool cards, chat composer) into typed `webview-ui/src/` modules with shared tests. |
| **P2** | Token estimator accuracy & 507 compaction | Include `toolCalls`, `tool_use`, `image`, and `options.tools` schemas in `ContextWindowManager` estimates and offer automatic context compaction retry on `507` / context-overflow responses. |
