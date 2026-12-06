# Champ Engineering Roadmap

Authoritative engineering roadmap and quality gates for **Champ** (`package.json` `2.10.7+`, updated 2026-12-06).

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

## 2. Active & Outstanding Roadmap

| Priority | Area | Work & Acceptance Criteria |
|---|---|---|
| **P0** | Release baseline & branch verification | Run `pnpm run build:webview`, `pnpm run test:unit`, `pnpm run test:integration`, `pnpm run test:e2e`, `pnpm run compile`, and VSIX/CLI packaging on `tui/minimal-ia-refactor` before merging to `master`; resolve the 2 unused-`error` ESLint warnings in `src/tools/git/github-api.ts`. |
| **P0** | Team YAML permission escalation fix | Default missing operator profile to `supervised` in `strictestPermissionProfile()` (`src/policy/profiles.ts`) and `TeamRunner` (`src/agent/team-runner.ts`) so team YAML `permissionProfile: autonomous` can restrict but never escalate above the operator floor; add adversarial unit tests. |
| **P0** | Isolated worktree diff & recovery | Capture tracked, staged, unstaged, and untracked files in `WorktreeManager.diff()` (`src/agent/delegation/safety.ts`); preserve the worktree and surface errors if diff capture or cleanup fails in `TeamRunner` (`src/agent/team-runner.ts`); add a real Git integration test with untracked files. |
| **P0** | IPv4/IPv6 CIDR SSRF validation | Replace regex/dot heuristics in `src/config/endpoint-onboarding.ts` with proper IPv4/IPv6 parsing (`node:net` `isIP` + CIDR bitmask checks) covering loopback, unspecified, IPv4-mapped IPv6 (`::ffff:0:0/96`), ULA (`fc00::/7`), full link-local (`fe80::/10`), and public IPv6 literals; add redirect-transition tests. |
| **P1** | Worktree isolation fail-closed | In `TeamRunner` (`src/agent/team-runner.ts`), fail the agent run before execution when `isolatedWorktree` is requested but `workspaceRoot` is missing or `WorktreeManager.create()` fails, instead of falling back to the shared workspace. |
| **P1** | Strict YAML boolean validation | Replace `Boolean(...)` coercion for `selfCritique`, `execution.checkpoints`, and `execution.isolatedWorktree` in `src/agent/team-loader.ts` with strict `typeof === "boolean"` checks so strings like `"false"`, numbers, and `null` are rejected; add unit tests. |
| **P1** | Settings TUI UX overhaul | Update `SettingsScreen` (`src/tui/screens/settings.tsx`) and `SETTINGS_REGISTRY` (`src/config/settings-registry.ts`) to remove the default `"All"` tab, raw keys, storage paths, and inline diagnostics; add search (`/`), inline toggle/enum/number/secret controls, consequence/source visibility, an `Advanced` toggle, and a separate `Diagnostics` view. |
| **P1** | VS Code webview onboarding & settings parity | Wire `SETTINGS_REGISTRY` (`src/config/settings-registry.ts`) into the extension→webview settings bridge; replace `renderOnboardingPanel()` in `webview-ui/static/main.js` with a Preact 4-step onboarding component in `webview-ui/src/components/`; incrementally migrate remaining legacy chat/composer/tool-card blocks out of `webview-ui/static/main.js` into `webview-ui/src/` with `build-sync.test.ts` and component tests. |
| **P1** | Browser DNS rebinding protection | Add IP-pinning / DNS resolver rules (`--host-resolver-rules` or IP-pinned `route.fulfill`) for Playwright and document driver-side network isolation for WebDriver/CDP. |
| **P1** | Parallel `TeamRunner` runtime locking | Integrate `OwnershipRegistry` and per-agent `StagedEdits` conflict detection into `TeamRunner` (including dynamic `SPAWN` agents and VS Code team runs). |
| **P1** | Checkpoint dirty-buffer safety | Check VS Code `textDocuments` (`isDirty`) and post-checkpoint file hashes before `CheckpointManager.restore()` / `CliCheckpointManager.restore()` overwrites user edits unless `--force` is passed. |
| **P2** | TUI transcript legacy cleanup | Remove or deprecate `kind: "role"` (`YOU`/`ASSISTANT` headings) from `buildTranscriptLines()` in `src/tui/transcript.ts` (and update its unit tests), and review `turn_footer` (`Agent · ...`) in `src/tui/app.tsx` to keep the OpenCode-style transcript minimal. |
| **P2** | Models & Agents screen polish | Hide raw internal IDs (`task.id`, `sessionId`, raw `modelDetails`) by default in `Models` and `Agents` views (`src/tui/app.tsx`) and surface clean status/routing with on-demand drill-down. |
| **P2** | Incremental module decomposition | After P0/P1 UI and security fixes land, incrementally extract keyboard routing/screen controllers from `src/tui/app.tsx`, worktree/permission lifecycle from `src/agent/team-runner.ts`, setup/config handlers from `src/cli.ts`, and feature services from `src/extension.ts` with tests after each extraction. |
| **P2** | Native Windows terminal shell & CI | Support `powershell`/`cmd` fallback in `ExecutionBackend` when `bash` is absent and enable Windows integration/E2E CI coverage. |
| **P2** | Token estimator accuracy & `507` compaction | Include `toolCalls`, `tool_use`, `image`, and `options.tools` schemas in `ContextWindowManager` estimates and offer automatic context compaction retry on `507` / context-overflow responses. |
