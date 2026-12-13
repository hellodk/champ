# Production UX & Parity Implementation Plan

Single execution plan to close the open **terminal TUI**, **VS Code webview**, **docs**, and **maintainability** backlog for [hellodk/champ](https://github.com/hellodk/champ).

**Version anchor:** `package.json` at plan authoring time (2.11.x).  
**CI gate for every PR:** `pnpm run lint`, `pnpm run check-types`, `pnpm run build:webview`, `pnpm run test:unit`, `pnpm run test:integration`, `pnpm run test:e2e` (see `.github/workflows/ci.yml`).  
**Process:** Acceptance criteria and named tests must exist before merge (`docs/IMPLEMENTATION_PLAN.md` §1).

**Issue sync:** Run `scripts/create-production-ux-github-issues.sh` once (or after plan edits) to ensure GitHub issues exist and carry `<!-- champ-roadmap-id: … -->` markers. The tracker is authoritative for closure; this document is authoritative for **order and implementation steps**.

---

## 1. Outcome

| Surface | Done when |
|---------|-----------|
| **TUI** | Lists viewport-safe at 60–140 cols; typed tool expanders; context rail on wide terminals; Models/Agents hierarchy finalized; `app.tsx` slimmed via extractions |
| **VS Code** | Settings editable from `SETTINGS_REGISTRY`; legacy `main.js` chat/composer/tools migrated to Preact; secrets never in webview state |
| **Docs / hygiene** | README clone fallback; `.gitignore` for local `champ-*.sh` helpers |
| **Release** | Full CI green on Ubuntu/macOS/Windows; manual TUI QA checklist signed off on the closing PR |

**Already closed (verify only, do not reopen):** [#332](https://github.com/hellodk/champ/issues/332) local-first onboarding, [#339](https://github.com/hellodk/champ/issues/339) context-overflow recovery.

---

## 2. Dependency graph

```mermaid
flowchart TD
  P0A["P0: #361 gitignore"]
  P0B["P0: #360 README fallback"]
  P1["P1: #357 viewport + cell width"]
  P2["P2: #340 TUI hierarchy"]
  P3["P3: #358 typed tool cards"]
  P4["P4: #356 context rail"]
  P5["P5: #341 decomposition"]
  P6["P6: #336 VS Code settings parity"]
  P7["P7: #337 webview migration"]
  EPIC["Epic: production-ux-milestone"]

  P0A --> EPIC
  P0B --> EPIC
  P1 --> P2
  P1 --> P3
  P1 --> P4
  P2 --> P4
  P3 --> P5
  P1 --> P5
  P6 --> P7
  P5 --> EPIC
  P6 --> EPIC
  P7 --> EPIC
```

**Parallelism:** P0A/P0B anytime. P6 can start early (registry bridge) but **finish after** P1–P4 so terminal UX patterns stabilize. P341 extraction PRs should stay **one seam per PR** and avoid conflicting with active TUI layout work—prefer extractions **after** P1 lands, interleaved with P2–P4.

---

## 3. Workstreams

### P0 — Docs & repo hygiene (1–2 PRs)

#### #361 — Ignore local `champ-*.sh` helper scripts  
`champ-roadmap-id: docs-ignore-local-helper-scripts` · GitHub **#361**

| Step | Action |
|------|--------|
| 1 | Add `/champ-*.sh` (repo root only) to `.gitignore` without disturbing existing rules |
| 2 | Add `test/unit/docs/gitignore.test.ts` asserting the pattern |
| 3 | Remove any committed helper scripts if present (do not delete user-local untracked files) |

**Tests:** unit gitignore test. **DoD:** `git status` no longer noise from local helper shells.

#### #360 — README clone-based install/update fallback  
`champ-roadmap-id: docs-readme-clone-install-fallback` · GitHub **#360**

| Step | Action |
|------|--------|
| 1 | Extend `README.md` Install section: when `install.sh` / release asset fails, clone + `pnpm install` + `node esbuild.mjs --production` + global pack install |
| 2 | Document `champ update` vs clone-pull-rebuild path |
| 3 | Add `test/unit/docs/readme-install.test.ts` string checks (pnpm-only, no npm) |

**Tests:** readme unit test. **DoD:** USER_GUIDE stays consistent or cross-links README.

---

### P1 — TUI foundation: viewport + terminal cells (1–2 PRs) — **BLOCKER**

#### #357 — Secondary lists viewport-aware and terminal-cell safe  
`champ-roadmap-id: tui-viewport-navigation-and-cell-width` · GitHub **#357**

| Step | Action |
|------|--------|
| 1 | Add `src/tui/viewport.ts` (or extend `chrome.ts`): `visibleSlice({ items, height, selectedIndex, scrollOffset })`, PageUp/Down helpers |
| 2 | Audit `chrome.ts` `truncate*` paths: ensure all layout budgets use `displayWidth` / `takeByCells` (already partially implemented—extend to any `.length`/`slice` leftovers) |
| 3 | Wire viewport into `screens/secondary.tsx`, `screens/agents.tsx`, `screens/models.tsx`, sessions/MCP/plan/review lists in `app.tsx` |
| 4 | Keep selection visible on Up/Down; stable empty/loading/error rows |
| 5 | Tests: `test/unit/tui/viewport.test.ts`, extend `chrome.test.ts` for emoji/CJK/combining marks; ink tests for 20/28/40 rows at 80 cols |

**Key files:** `src/tui/chrome.ts`, `src/tui/screens/*.tsx`, `src/tui/app.tsx`, `test/unit/tui/chrome.test.ts`, `test/integration/tui-field-cursor.integration.test.ts` (regression).

**DoD:** No unreachable selected rows; no horizontal overflow at 60/80/100/120/140 columns per issue AC.

---

### P2 — TUI information hierarchy (1 PR + manual QA)

#### #340 — Finalize Models, Agents, narrow-terminal hierarchy  
`champ-roadmap-id: tui-final-ux-polish` · GitHub **#340**

| Step | Action |
|------|--------|
| 1 | Audit `screens/models.tsx`, `screens/agents.tsx`, default list rows: hide raw session/task/model IDs; show human labels + health/status |
| 2 | Detail drill-down (existing pattern): technical IDs only in expanded/detail view |
| 3 | Revisit `turn_footer` / transcript chrome in `transcript.ts` + `activity.ts`; keep diagnostics off default chat at `low`/`medium` verbosity |
| 4 | Keyboard nav tests at compact/standard/wide breakpoints (`layoutBreakpoint`) |
| 5 | **Manual QA:** attach terminal notes/screenshots for 60/80/100/140 cols (required before close) |

**Tests:** extend `test/unit/tui/screens.test.tsx`, `gaps.test.tsx`, snapshot-style ink frames where stable.

**Depends on:** P1 (#357).

---

### P3 — Typed expandable tool activity cards (2–3 PRs)

#### #358 — Typed expandable tool cards  
`champ-roadmap-id: tui-typed-expandable-tool-cards` · GitHub **#358**

| Step | Action |
|------|--------|
| 1 | Add `src/tui/tool-renderers/` with pure functions per family: file R/W/edit, search, shell, test, git, delegation, MCP |
| 2 | Input: `ToolRecord` + `ToolPreview` from `tool-events.ts`; no string parsing of prior output |
| 3 | Integrate expand/collapse in transcript activity groups; preserve `Ctrl-E` binding and focus rules |
| 4 | Redaction + width clamps reuse safety/observability helpers |
| 5 | Tests per family: running/success/failure/missing result; `transcript-perf.test.ts` must stay green |

**Key files:** `src/tui/tool-events.ts`, `src/tui/transcript.ts`, `src/tui/activity.ts`, new renderers.

**Depends on:** P1 (#357). Can parallel P2 after P1 lands.

---

### P4 — Workspace context rail (1 PR + manual QA)

#### #356 — Responsive workspace context rail  
`champ-roadmap-id: tui-workspace-context-rail` · GitHub **#356**

| Step | Action |
|------|--------|
| 1 | Add `ContextRail` component: wide (`layoutBreakpoint === "wide"`, 120+ cols) right column; chat keeps ≥ documented min width |
| 2 | Data from existing `TuiState` / runtime header only: workspace, model, route, permission profile, context %, MCP health summary, changed files from structured tool records |
| 3 | Standard/compact: no rail; same facts via existing details / `Ctrl-E` surfaces |
| 4 | Pure render: no FS/network in components |
| 5 | Tests: column widths 60/80/100/120/140; short terminal heights |

**Depends on:** P1, P2 (layout stable).

---

### P5 — Incremental module decomposition (ongoing, many small PRs)

#### #341 — Reduce orchestration-module concentration  
`champ-roadmap-id: incremental-core-module-decomposition` · GitHub **#341**

| Order | Extraction target | Suggested new module |
|-------|-------------------|----------------------|
| 5a | TUI keyboard routing | `src/tui/input-router.ts` |
| 5b | TUI screen controllers | `src/tui/screens/chat-controller.tsx` (or per-screen hooks) |
| 5c | `team-runner.ts` scheduling vs worktree lifecycle | `src/agent/team-worktree-lifecycle.ts` |
| 5d | `cli.ts` command dispatch | extend existing `src/cli/*-commands.ts` |
| 5e | `extension.ts` activation | further use `extension-helpers.ts`, `extension-team-helpers.ts` |

**Rules:** one responsibility per PR; move tests with behavior; no circular imports; no line-count-only splits.

**Depends on:** P1 landed; avoid large `app.tsx` edits overlapping P2–P4—schedule 5a–5b after P4 or between P2/P3 PRs.

---

### P6 — VS Code settings & onboarding parity (2–4 PRs)

#### #336 — VS Code onboarding/settings vs shared config model  
`champ-roadmap-id: vscode-onboarding-settings-parity` · GitHub **#336**

| Step | Action |
|------|--------|
| 1 | Ensure `chat-view-provider.ts` broadcasts full `SETTINGS_REGISTRY` metadata + current values (typed bridge) |
| 2 | Extend `SettingsPanel.tsx`: inline edit for non-secret types; validation from registry; save via host messages |
| 3 | Secrets: host-only `SecretStorage` / keyring; webview gets redacted placeholders only |
| 4 | Onboarding: `OnboardingPanel.tsx` must mirror CLI/TUI verification states (`onboarding-flow.ts`) |
| 5 | Tests: `test/unit/webview/migrated-panels.test.ts`, new cases for edit/save/validation/redaction |
| 6 | Docs: `USER_GUIDE.md` + `CONFIG.md` aligned with registry keys |

**DoD:** Generic registry entries are **not** read-only in VS Code; upgrade path for existing `~/.champ` configs.

---

### P7 — Legacy webview DOM migration (3–6 PRs)

#### #337 — Migrate `main.js` to Preact  
`champ-roadmap-id: webview-legacy-dom-migration` · GitHub **#337**

Migrate **one bounded area per PR** (issue scope):

| PR slice | From | To |
|----------|------|-----|
| 7a | Composer + slash autocomplete DOM | `webview-ui/src/components/ChatComposer.tsx` |
| 7b | Tool call / result cards | `webview-ui/src/components/ToolMessage.tsx` |
| 7c | Message edit controls | typed component + tests |
| 7d | Stray DOM onboarding/settings | delete dead paths superseded by P6 |

After each slice: delete migrated logic from `webview-ui/static/main.js`; `test/unit/webview/build-sync.test.ts` green.

**Depends on:** P6 registry bridge (7a–7c assume stable message contracts from `src/ui/messages.ts`).

---

## 4. Suggested PR sequence (minimum wall-clock)

| # | PR theme | Closes |
|---|----------|--------|
| 1 | gitignore + README tests | #361, #360 |
| 2 | Viewport + cell width | #357 |
| 3 | Models/Agents hierarchy + transcript chrome | #340 |
| 4 | Tool renderer slice 1 (file + shell) | partial #358 |
| 5 | Tool renderer slice 2 (git, test, MCP, search) | #358 |
| 6 | Context rail | #356 |
| 7 | TUI input-router extraction | partial #341 |
| 8 | VS Code settings editable | partial #336 |
| 9 | VS Code onboarding parity completion | #336 |
| 10 | Webview composer migration | partial #337 |
| 11 | Webview tool cards migration | partial #337 |
| 12 | Remaining main.js deletion + final #341 slices | #337, #341 |

Adjust slice count to keep PRs reviewable (&lt; ~400 lines meaningful diff where possible).

---

## 5. Manual QA checklist (required on final milestone PR)

Run `champ --tui` from a clean `CHAMP_HOME` temp dir and VS Code extension from `pnpm run compile`:

- [ ] Terminal widths: **60, 80, 100, 120, 140** columns; heights **20, 28, 40** rows  
- [ ] Long paths, CJK model names, emoji in chat; `NO_COLOR=1` and colored modes  
- [ ] Approval diff preview; queue message while busy; session switch; MCP screen  
- [ ] VS Code: onboarding, settings save, tool stream, cancel, approval dialog  
- [ ] `scripts/run-local-ci.mjs` or full CI locally before merge  

Attach checklist results to epic/issue comment.

---

## 6. Issue ↔ roadmap ID map

| GitHub | Roadmap ID | Phase |
|--------|------------|-------|
| [#360](https://github.com/hellodk/champ/issues/360) | `docs-readme-clone-install-fallback` | P0 |
| [#361](https://github.com/hellodk/champ/issues/361) | `docs-ignore-local-helper-scripts` | P0 |
| [#357](https://github.com/hellodk/champ/issues/357) | `tui-viewport-navigation-and-cell-width` | P1 |
| [#340](https://github.com/hellodk/champ/issues/340) | `tui-final-ux-polish` | P2 |
| [#358](https://github.com/hellodk/champ/issues/358) | `tui-typed-expandable-tool-cards` | P3 |
| [#356](https://github.com/hellodk/champ/issues/356) | `tui-workspace-context-rail` | P4 |
| [#341](https://github.com/hellodk/champ/issues/341) | `incremental-core-module-decomposition` | P5 |
| [#336](https://github.com/hellodk/champ/issues/336) | `vscode-onboarding-settings-parity` | P6 |
| [#337](https://github.com/hellodk/champ/issues/337) | `webview-legacy-dom-migration` | P7 |
| *(created by script if missing)* | `production-ux-milestone` | Epic |

---

## 7. After completion

1. Close issues only when AC + CI + manual QA are satisfied.  
2. Replace §3 backlog table in `docs/IMPLEMENTATION_PLAN.md` with a short “Production UX milestone complete” note and link here.  
3. Tag release per `docs/RELEASING.md` when product owner approves.