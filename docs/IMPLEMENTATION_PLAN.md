# Champ Engineering Roadmap

Authoritative engineering roadmap and quality gates for **Champ** (`package.json` `2.11.2`, updated 2026-12-07).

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

## 3. Current follow-up backlog (2026-12-07)

The table above records completed remediation work. The following issues are
the current follow-up scope; do not treat partial migration/extraction as fully
complete merely because an earlier slice has merged.

| Issue | Area | Current status / remaining acceptance |
|---|---|---|
| [#332](https://github.com/hellodk/champ/issues/332) | Local-first onboarding | CLI Enter now selects Local; this patch adds the Ollama quick-start. Confirm against a clean install. |
| [#336](https://github.com/hellodk/champ/issues/336) | VS Code settings parity | Open: generic registry-backed settings are displayed read-only; typed editing, validation, and save/apply behavior remain. |
| [#337](https://github.com/hellodk/champ/issues/337) | Legacy webview migration | Open: Preact panel migrations landed, but legacy chat/composer/tool rendering remains in `webview-ui/static/main.js`. |
| [#339](https://github.com/hellodk/champ/issues/339) | Context overflow recovery | This patch narrows 507 detection to explicit HTTP/status or memory-admission errors and adds regression tests. |
| [#340](https://github.com/hellodk/champ/issues/340) | TUI information hierarchy | This patch removes transcript role markers and hides opaque session/run IDs in default lists. Complete 60/80/100/140-column visual QA before closing. |
| [#341](https://github.com/hellodk/champ/issues/341) | Module decomposition | This slice extracts checksummed team-run checkpoint persistence into `src/agent/team-run-checkpoints.ts`; `src/tui/app.tsx`, `src/cli.ts`, and `src/extension.ts` remain follow-up seams. |

The issue tracker is the source of truth for acceptance and closure. Close only
the items whose acceptance criteria and CI checks are satisfied.
