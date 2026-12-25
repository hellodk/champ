# Champ Engineering Roadmap

Authoritative engineering roadmap and quality gates for **Champ** (`package.json` `2.22.0`, updated 2026-12-23).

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
2. **Single source of truth**: `package.json` owns version; `src/config/settings-registry.ts` owns settings metadata; `webview-ui/src/` owns compiled TypeScript/Preact webview logic (`webview-ui/dist/` is generated via `pnpm run build:webview` and guarded by `test/unit/webview/build-sync.test.ts`).
3. **Hermetic tests**: CLI tests must isolate `~/.champ` via `CHAMP_HOME` and mock network boundaries deterministically.

---

## 2. Active & Completed Roadmap

All P0, P1, and P2 remediation items from the 2026-12-06 review have been implemented and merged:

| Priority | Area | Status & Verification |
|---|---|---|
| **P0** | Release baseline & branch verification | **Done** (`075bfd1`, `d6189a7`): `github-api.ts` lint warnings resolved; `build:webview`, `check-types`, `lint`, `test:unit`, `test:integration`, `test:e2e`, and `Supply Chain` green across Ubuntu, macOS, and Windows. |
| **P0** | Team YAML permission escalation fix | **Done** (`075bfd1`): `strictestPermissionProfile()` defaults missing operator profile to `supervised`. |
| **P0** | Isolated worktree diff & recovery | **Done** (`075bfd1`): `WorktreeManager.diff()` captures untracked files; `TeamRunner` preserves worktrees and surfaces diff/cleanup errors. |
| **P0** | IPv4/IPv6 CIDR SSRF validation | **Done** (`075bfd1`): `node:net` `isIP` + CIDR bitmask validation in `src/config/endpoint-onboarding.ts`. |
| **P1** | Worktree isolation fail-closed | **Done** (`075bfd1`): `TeamRunner` fails closed when `isolatedWorktree` is requested without `workspaceRoot`. |
| **P1** | Strict YAML boolean validation | **Done** (`075bfd1`): `parseOptionalBoolean` in `src/agent/team-loader.ts`. |
| **P1** | Settings TUI UX overhaul | **Done** (`075bfd1`): `/` search, inline controls, `Advanced` toggle, separate `Diagnostics` view. |
| **P1** | VS Code webview onboarding & settings parity | **Done** (`d6189a7` + follow-up): `SETTINGS_REGISTRY` bridge + Preact `OnboardingPanel`, `SettingsPanel`, `McpPanel`, `AddModelDialogue`, and `ApprovalDialog` in `webview-ui/src/components/`. |
| **P1** | Browser DNS rebinding protection | **Done** (`d6189a7`): Playwright `--host-resolver-rules` + session IP pinning + WebDriver/CDP isolation docs. |
| **P1** | Parallel `TeamRunner` runtime locking | **Done** (`d6189a7`): `OwnershipRegistry` + per-agent `StagedEdits` conflict detection. |
| **P1** | Checkpoint dirty-buffer safety | **Done** (`d6189a7`): `isDirty` + post-checkpoint SHA-256 hash verification in `CheckpointManager` and `CliCheckpointManager`. |
| **P2** | TUI transcript legacy cleanup | **Done** (`075bfd1`): removed `kind: "role"` headings and hid `turn_footer` in `low`/`medium` verbosity. |
| **P2** | Models & Agents screen polish | **Done** (`075bfd1`): clean summary rows with on-demand detail drill-down. |
| **P2** | Incremental module decomposition | **Done**: extracted TUI screens (`models.tsx`, `agents.tsx`, `diagnostics.tsx`, `secondary.tsx`), `team-runtime-safety.ts`, `extension-team-helpers.ts`, `extension-helpers.ts`, and `cli-output-helpers.ts`. |
| **P2** | Native Windows terminal shell & CI | **Done** (`d6189a7`): `powershell`/`cmd` fallback in `ExecutionBackend` + `windows-latest` CI matrices. |
| **P2** | Token estimator accuracy & `507` compaction | **Done** (`d6189a7`): `toolCalls`/`tool_use`/`image`/`options.tools` estimation + `compactForRetry()` on `507`. |

## 3. Production UX milestone status (#364)

| Issue | Area | Current status / verification |
|---|---|---|
| [#332](https://github.com/hellodk/champ/issues/332) | Local-first onboarding | **Closed / verified**: CLI Enter selects Local; Ollama quick-start covered. |
| [#339](https://github.com/hellodk/champ/issues/339) | Context overflow recovery | **Closed / verified**: narrow 507 detection + compaction retry tests. |
| [#360](https://github.com/hellodk/champ/issues/360), [#361](https://github.com/hellodk/champ/issues/361) | Docs & repo hygiene | **Closed / verified**: README clone install fallback + `/champ-*.sh` gitignore. |
| [#357](https://github.com/hellodk/champ/issues/357) | TUI viewport + cell width | **Implemented & unit-tested**: `list-viewport.ts`, `display-width.ts`, `ChatComposer`/`SettingsScreen`/`PlanScreen`/`HelpScreen` clamping, `PageUp`/`PageDown` across all list screens, filtered session cursor clamping, 60–140 × 20/28/40 tests. |
| [#340](https://github.com/hellodk/champ/issues/340) | TUI information hierarchy | **Implemented & unit-tested**: raw IDs hidden in default Models/Agents/header lists (detail drill-down on demand), endpoint health + routing summary, breakpoint tests across 60/80/100/140 cols. Manual terminal QA sign-off before closing. |
| [#358](https://github.com/hellodk/champ/issues/358) | Typed expandable tool cards | **Implemented & unit-tested**: pure per-family renderers in `src/tui/tool-renderers/`, `ActivityCards.tsx`, `transcript.ts` adapter, running/success/failure/missing-result matrix + `ToolPreview` + redaction + width clamps. |
| [#356](https://github.com/hellodk/champ/issues/356) | Responsive workspace context rail | **Implemented & unit-tested**: `ContextRail` on 120+ cols / 28+ rows, `chatTranscriptWidth(columns, rows)` wired into `app.tsx`, short-height & compact collapse tests. |
| [#341](https://github.com/hellodk/champ/issues/341) | Incremental module decomposition | **Extracted & unit-tested**: `team-run-checkpoints.ts`, `src/tui/input-router.ts`, `src/tui/screens/chat-controller.ts`, `src/agent/team-worktree-lifecycle.ts`, `src/cli/session-commands.ts`, `src/extension-helpers.ts` secret helpers. |
| [#336](https://github.com/hellodk/champ/issues/336) | VS Code settings & onboarding parity | **Implemented & unit-tested**: `SETTINGS_REGISTRY` bridge + `restartRequired` + `agent.yoloMode` alignment, `OnboardingPanel` URL validation & partial-readiness UI, `apiKeySaver` SecretStorage persistence on onboarding completion, `USER_GUIDE.md`/`CONFIG.md` aligned. |
| [#337](https://github.com/hellodk/champ/issues/337) | Legacy webview DOM → Preact | **Closed** — Preact owns chat UI; `chat-shell-bootstrap.ts` in `components.js` (no `static/main.js`); `build-sync.test.ts` parity assertions. |

The issue tracker is the source of truth for acceptance and closure. Close only
the items whose acceptance criteria, CI checks, and manual QA (§5) are satisfied.

---

## 4. TS CLI sunset + README program (2026-12)

**Master plan:** [plans/TS_SUNSET_UX_README_PLAN.md](plans/TS_SUNSET_UX_README_PLAN.md)  
**Decision (proposed):** [plans/DECISION_MAXIMUM_RUST.md](plans/DECISION_MAXIMUM_RUST.md) — maximum Rust for TUI + extension agent via bundled RPC  
**User-facing copy:** [../README.md](../README.md) (comparison, quickstart, migration timeline)  
**Issue sync:** `scripts/create-ts-sunset-roadmap-github-issues.sh` (`--apply` creates missing epics; idempotent via `champ-roadmap-id` markers).

### 4.1 GitHub epics (tracker)

| GitHub | Roadmap ID | Scope | Status |
|--------|------------|-------|--------|
| [#525](https://github.com/hellodk/champ/issues/525) | `ts-cli-sunset-v3` | Remove `champ-ts`, Ink, `ts_delegate` in **v3.0.0** | **Done** — v3.0.0 metadata-only npm; `champ-ts` bin + install tarball path removed; Ink dev-only in local `dist/cli.js` |
| [#526](https://github.com/hellodk/champ/issues/526) | `ratatui-p0-parity` | Ratatui-only TUI: chat, approvals, sessions, models | **Closed** — W-VERIFY V.1 automated gate + engineer sign-off ([#619](https://github.com/hellodk/champ/pull/619)) |
| [#527](https://github.com/hellodk/champ/issues/527) | `rust-zero-delegate` | Native hot paths; delete `ts_delegate` | **Done** — `ts_delegate.rs` removed; `CHAMP_USE_TS_CLI` warns + native path |
| [#528](https://github.com/hellodk/champ/issues/528) | `readme-ga-positioning` | README comparison, quickstart, sunset copy | **Closed** (#524 + readme-comprehensive tests) |
| [#600](https://github.com/hellodk/champ/issues/600) | `mainjs-retirement` | Retire legacy `main.js`; typed bootstrap in bundle | **Closed** ([#621](https://github.com/hellodk/champ/pull/621)) |

### 4.2 Workstream status

| Workstream | Delivered (merged) | Outstanding |
|------------|-------------------|-------------|
| **W-GATE** — CI + release | **Done** — #523/#524/#521; #532 PR CI; #534 queued-runner skip + LSP; **G.4** P0 triples in `release.yml` + `install.sh` Windows/Git Bash detect; **v2.22.2** ([#533](https://github.com/hellodk/champ/pull/533)) | Post-release smoke (G.5): `install.sh` → `champ doctor` on each triple |
| **W-RUST** — zero delegate | `zero_ts_delegate_gate.rs`; `test/integration/rust-no-ts-delegate.integration.test.ts`; `ts_delegate` removed (#527) | Browser/Playwright native path (post-v3 follow-up) |
| **W-RAT** — Ratatui P0 | Native TUI default; #526 closed; published Ink/`champ-ts` paths removed (#525 / v3.0) | — |
| **W-WV** — webview shrink | W.1–W.3 + **#600** closed: `chat-shell-bootstrap.ts` in `components.js`; `static/main.js` removed | MR-4 LOC budgets on extension glue |
| **W-DOCS** — README | #524: category comparison table, 3-step quickstart, migration table, `USER_GUIDE` CLI↔IDE matrix | `docs/INSTALL.md` lockstep for v3 install copy |
| **W-INK / W-NPM** | v3.0.0 metadata-only npm; `CHAMP_INSTALL_TS` / tarball install hard-fail ([#621](https://github.com/hellodk/champ/pull/621)) | v2.23.x deprecation notice sweep (optional) |
| **W-VERIFY** | V.1 automated matrix + [engineer sign-off](plans/W-VERIFY_V1_ENGINEER_SIGNOFF_2026-12-25.md); V.2 bootstrap line CI; `pnpm run w-verify:v1-live` | Product live `champ --tui` session (manual) |
| **W-PARITY** / **W-RUST-EXT** | P.2 contract; P.3/E.2 **MR-2 default on** ([#619](https://github.com/hellodk/champ/pull/619)); E.3 **MR-3** ([#617](https://github.com/hellodk/champ/pull/617)) | **MR-4** LOC budgets + TS glue shrink ([#337](https://github.com/hellodk/champ/issues/337) / [#600](https://github.com/hellodk/champ/issues/600)) |

### 4.3 Recent merge record

| PR | Summary |
|----|---------|
| [#523](https://github.com/hellodk/champ/pull/523) | Strict turn-state transitions; workspace LSP limits removed; versionless stale diagnostic hardening |
| [#524](https://github.com/hellodk/champ/pull/524) | README positioning; TS sunset install path; zero-delegate gates; `main.js` budget; related CLI-rs fixes |
| [#532](https://github.com/hellodk/champ/pull/532) | PR CI without macOS runner dependency (`full-platform.yml` nightly) |
| [#534](https://github.com/hellodk/champ/pull/534) | Skip matrix legs queued &gt;3m; release P0 triples; LSP integration test stabilization |
| [#533](https://github.com/hellodk/champ/pull/533) | **v2.22.2** release (G.4 assets on tagged publish) |
| [#592](https://github.com/hellodk/champ/pull/592) | W-WV W.1 `main.js` bootstrap + Ratatui models fixture |
| [#617](https://github.com/hellodk/champ/pull/617) | MR-3 Rust index/LSP/MCP delegation when `rustAgent` is on |
| [#619](https://github.com/hellodk/champ/pull/619) | MR-2 default-on; W-VERIFY V.1 sign-off; closes #526 |
| [#621](https://github.com/hellodk/champ/pull/621) | #600 `main.js` retirement; v3.0.0 npm metadata-only (#525); `w-verify:v1-live` |

Close epics only when plan §14 definition-of-done boxes are satisfied and required CI is green on `master`.
