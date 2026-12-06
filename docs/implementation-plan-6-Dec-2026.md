# Implementation Plan — TUI IA + Onboarding (2026-12-06)

## Status

- Plan/design document for review. **No implementation code changed as part of this document.**
- Scope requested: TUI information architecture + onboarding screen designs, then implementation.
- Repo facts (verified): Ink/React TUI (`src/tui/*`, Ink 3 / React 18), CLI entry (`src/cli.ts`), shared agent/runtime (`src/agent/*`), config/endpoint registry (`src/config/*`), policy/profile enforcement (`src/policy/*`), MCP (`src/mcp/*`), team runner + `WorktreeManager` (`src/agent/*`).
- Existing working tree already has unrelated/uncommitted changes; this plan does not account them as complete.

## Non-negotiable constraints

- Keep existing Ink/React TUI. **No Bubble Tea / Ratatui migration.**
- No agent/runtime rewrite. No new config DB.
- No breaking config changes; preserve `providers.json`, `config.yaml`, keyring, VS Code SecretStorage, existing migration.
- No weakened permission enforcement. No silent fallbacks. No plaintext secrets in config.
- Preserve existing structured agent events, tool execution metadata, approvals, activity tracking, observability. **Change presentation only.**
- Discard the earlier dashboard-style chat wireframe (no YOU/CHAMP labels, no message cards/boxes, no permanent agent-activity dashboard).

## Design direction (mandatory)

OpenCode-like minimal conversational TUI: clean transcript, minimal chrome, unobtrusive status, persistent input.

- No role headings (`YOU` / `CHAMP`), no boxed conversation messages, no decorative separators.
- User prompt and assistant response render as one continuous transcript with natural spacing and subtle distinction.
- Tool execution is inline: compact running line with spinner + meaningful description, then collapsed summary; expandable on demand for command/output/file changes/errors/details.
- No permanent dashboard area for agent activity. Detailed telemetry remains available on demand.
- Minimal borders/icons/badges/status panels. Semantic colors only where meaningful.
- Works in narrow terminals; no Nerd Font dependency; light/dark terminal safe.
- Keyboard navigation predictable; interactive controls discoverable.

## TUI IA (4 primary screens)

| Primary screen | Purpose | Secondary destinations (contextual / palette, not permanent tabs) |
|---|---|---|
| **Chat** (default) | Conversation, inline tool execution, approvals, composer | Conversation, activity/details drawer, tool execution details, approvals, session history/resume |
| **Agents** | Agent/team execution visibility | Running agents, teams, workflow executions, task queue/plan, execution history |
| **Models** | Provider/model/routing management | Providers, endpoints, model catalogue, model capabilities, routing rules/assignments, endpoint health |
| **Settings** | Configuration by intent | General, Agent behavior, Permissions & security, Context & indexing, MCP & integrations, Appearance/Telemetry |

Navigation model:
- Primary switch: command palette (`Ctrl+P`) + single-key shortcuts shown in footer/help; optional top-level screen switch key (`Ctrl+1..4` or equivalent, final keys decided during implementation/tests).
- Secondary destinations open as contextual panels/drawers/subviews inside the active primary screen; they do not add permanent tabs.
- Escape/back returns to previous view; `?` opens help/shortcuts.

## Screen designs (review)

Wireframes are structural (not exact terminal dimensions). They follow the minimal conversational style.

### 1) Chat (default)

```text
champ  ~/projects/vs-code-plugin  supervised  ● connected
qwen3-coder · ollama                                    agent

 Refactor the provider discovery implementation.

 I'll inspect the discovery flow and identify the changes.

 ⠋ Reading src/config/endpoint-onboarding.ts
 ✓ Read 4 files
 ⠋ Editing provider discovery
 ✓ Modified 2 files
 ⠋ Running tests
 ✓ pnpm vitest test/unit/config/endpoint-onboarding.test.ts (4 passed)

 Updated redirect validation and added regression coverage.
 [expand details]  (selected: shows tool args/output/diff/error)

────────────────────────────────────────────────────────────────
› Type a message...                               (multiline)
@ attach  / commands  mode:agent  model:qwen3-coder
qwen3-coder · ollama · ctx 36% · supervised   ^P commands  ^T details  ? help
```

Notes:
- No `YOU`/`CHAMP` labels. No message boxes/cards.
- User text and assistant text are plain transcript blocks.
- Tool lines are inline. Running = spinner + action. Done = compact summary. Failed = red summary + expandable error.
- `[expand details]` / `^T` opens on-demand details (tool input/output, diff, stderr, duration, tokens, model). Details are collapsed by default.
- Header/footer are one line each when space allows; secondary metadata hides below 80 cols.

### 1a) Chat — expanded tool details (on demand)

```text
 ✓ Modified 2 files                                    4.2s
   - src/config/endpoint-onboarding.ts
   - test/unit/config/endpoint-onboarding.test.ts
   diff: +42 -6  (enter: open diff, esc: close)

 ✓ pnpm vitest ...                                     8.1s
   4 passed, 0 failed
   output: (collapsed, enter to view)
```

### 1b) Chat — approval (dedicated, policy-aware)

```text
 Approval required
 Execute command: pnpm test
 Directory: ~/projects/vs-code-plugin
 Risk: supervised policy requires confirmation

 [Allow once]  [Allow for session]  [Deny]
 ^enter allow once   s allow session   d deny   ? details
```

Notes:
- Not rendered as a normal assistant message.
- Actions shown only when policy/profile allows them (read-only/autonomous/supervised respected). Deny always available.
- Includes command/path/context; no hidden action.

### 1c) Chat — compact width (<80 cols)

```text
qwen3-coder · ollama · supervised ●
 Refactor provider discovery.

 I'll inspect the discovery flow.

 ✓ Read 4 files
 ⠋ Running tests

› Type a message...
^P cmds ^T details ? help
```

Notes:
- Hides secondary metadata (workspace/context %) first.
- Never truncates important error text; wraps instead.
- Same keyboard actions available.

### 2) Agents

```text
Agents                                            ^P commands
Running (1)  Teams  Tasks  History

 ⠋ devops-deployment-review / preksha_pipeline_review   running  42s
   model qwen3-coder · tools 6 · tokens 3.2k
   last: Running tests
   [enter details] [x stop]

 ✓ code-review / repo-scan                               done     18s
   3 findings · 2 files changed

 History
  2026-12-06 16:30 IST  devops-daily-standup   done      7 agents
  2026-12-06 15:10 IST  devops-incident         failed    1 blocked

qwen3-coder · ollama · supervised                esc back  ? help
```

Notes:
- Compact task list for parallel agents; no permanent dashboard.
- Details (on demand): agent name, activity, model, duration, token usage, tool calls, status, errors, owned paths.
- Actions respect runtime capabilities (stop/cancel only where supported).

### 3) Models

```text
Models                                            ^P commands
Providers  Endpoints  Catalog  Routing  Health

 ● ep_0bcf4b96  MLX local (default)
   http://192.168.1.64:8030/v1  openai-compatible
   models: 12 discovered  health: reachable
   active: mlx-community/gemma-4-e2b-it-4bit

 ● ep_8fa8a207  Ollama local
   http://127.0.0.1:11434/v1
   models: 4 discovered  health: reachable

 Assignments
   coding: ep_0bcf4b96 / gemma-4-e2b-it-4bit
   chat:   auto
   embed:  not configured

 [enter manage] [t test] [r refresh] [m set active model]

qwen3-coder · ollama · supervised                esc back  ? help
```

Notes:
- Shows connectivity/auth/discovery/health separately where known.
- Model selection shows capability/context/tool-calling/status when available; unknown values shown as unknown (no guessing).
- Model switch keeps session context (controller history preserved); UI updates active model after successful switch.

### 4) Settings

```text
Settings                                          ^P commands
General  Agent behavior  Permissions  Context  MCP  Appearance

 Permissions & security
   Default profile            [Supervised ▾]
   Read files                 Allow
   Modify files               Supervised (approval required)
   Execute commands           Supervised (approval required)
   Git commit/push            Approval required
   MCP tool execution         Approval required
   Outside workspace          Denied / Approval (effective policy)

 Effective policy source: managed > user > project > session
 (UI reflects effective policy; no weakening)

 [enter edit] [space toggle/select] [esc back]

qwen3-coder · ollama · supervised                esc back  ? help
```

Notes:
- Organized by intent, not raw config keys.
- Every setting has label + short description + safe default (from registry in implementation).
- Sensitive values never displayed back; secrets edited via secure input.

## Onboarding flow (review)

One flow, four steps. Same logic reused by CLI/TUI (and mapped for VS Code where applicable); different renderer. No arbitrary network scan; only detect known local endpoints (localhost/common local ports) when explicitly invoked.

### Step 1 — Inference source

```text
Welcome to Champ

Choose where models run:
 ● Local inference (Ollama, MLX, llama.cpp, vLLM, LM Studio)
 ○ Cloud provider (Anthropic, OpenAI, Gemini)
 ○ Custom OpenAI-compatible endpoint
 ○ Use existing configuration

 Detected local endpoints (optional): http://localhost:11434 (Ollama)

 [Continue]  [Cancel]
```

### Step 2 — Connect provider

```text
Connect provider

 Provider:  Ollama
 Endpoint:  http://localhost:11434
 API key:   (not required) / [enter securely]

 [Test connection]

 Results (separate):
   Connectivity:      ✓ reachable
   Authentication:    ✓ not required
   Model discovery:   ✓ 4 models found
   Inference test:    ✓ responded
   Tool calling:      ✓ supported / ⚠ unknown / ✗ not supported

 [Back] [Continue]
```

Notes:
- Never report “ready” from connectivity alone.
- Cloud providers require secure API key entry; key stored in keyring/SecretStorage, not YAML/JSON plaintext.

### Step 3 — Model selection

```text
Select models

 Coding model (required)
 ● qwen3-coder
   provider: Ollama  context: 32k (reported)  tools: supported  status: available

 ○ qwen2.5-coder
   provider: Ollama  context: unknown         tools: unknown    status: available

 Optional assignments
   Chat:      [Auto ▾]
   Embedding: [Not configured ▾]
   Completion:[Auto ▾]

 [Back] [Continue]
```

Notes:
- Show only known facts; unknown capabilities labeled unknown.
- Do not force all assignments.

### Step 4 — Security & execution

```text
Security & execution

 Default permission profile
 ● Supervised (recommended) - ask before sensitive actions
 ○ Read-only - inspect/explain, no file/command mutations
 ○ Autonomous - allow within configured permissions/policy

 Optional
 [ ] Enable semantic indexing now
 [ ] Configure MCP integrations later

 [Back] [Finish]
```

### Final

```text
Champ is ready

 ✓ Provider connected
 ✓ Model selected
 ✓ Inference test passed (or: not run / failed - shown truthfully)
 ✓ Permission profile: Supervised

 [Start chat] [Open Models] [Open Settings]
```

## Implementation plan

### Phase 0 — Baseline (P0, before UI changes)
1. Run and record actual results (user runs): typecheck, lint, unit, integration, e2e, build, VSIX package, npm CLI package.
2. Save outputs under `test-reports/` (or project’s established report location) and summarize pass/fail counts from reports.
3. Capture current TUI behavior/screenshots manually for before/after.

Acceptance: baseline report exists; no “green” claim without command output/report.

### Phase 1 — Critical fixes (P0/P1, separate small PRs)
1. **Endpoint redirect validation** — `src/config/endpoint-onboarding.ts`
   - Add safe redirect handling (block unsafe redirect targets; preserve legitimate local/provider flows as explicitly allowed).
   - Regression tests for allowed/blocked redirects.
2. **Bounded provider error responses** — `src/providers/openai-compatible.ts` (and other providers if same pattern)
   - Cap body read; truncate/redact; preserve status/code/short actionable message.
   - Regression tests including oversized body and 507 memory-admission style response.
3. **Setup verification semantics** — `src/cli/setup.ts`, `src/config/model-discovery.ts`
   - Separate connectivity/auth/discovery/inference/tool-calling results.
   - Regression tests for partial success/failure states.
4. **TUI settings completeness** — `src/tui/app.tsx` / settings screen
   - Expose all existing settings (no hidden/truncated entries). Temporary until registry-driven UI.

Acceptance: each fix has regression test; existing behavior preserved; user-run tests pass.

### Phase 2 — TUI IA + minimal chat (P0)
1. **IA/state** — `src/tui/state.ts`, `src/tui/app.tsx`
   - Reduce primary screens to Chat/Agents/Models/Settings.
   - Route existing screens (sessions/review/tasks/plan/context/usage/mcp/config/doctor) as secondary views/panels.
2. **Chat transcript** — `src/tui/transcript.ts`, `src/tui/app.tsx`
   - Remove role labels/cards/boxes/permanent activity dashboard.
   - Render continuous transcript; minimal styling.
3. **Inline tool execution** — `src/tui/tool-events.ts`, `src/tui/activity.ts`, transcript
   - Running spinner + action; collapsed success/error summary; expand for details.
4. **Approval panel** — `src/tui/screens/approval.tsx`
   - Dedicated block; actions from effective policy/profile.
5. **Composer/header/footer** — `src/tui/composer.ts`, `src/tui/chrome.ts`, chat screen
   - Minimal, fixed composer; minimal header/footer; discoverable shortcuts.
6. **Responsive layout** — `src/tui/theme.ts` + layout helpers/components
   - Breakpoints <80 / 80–119 / 120+; wrapping; no critical truncation.

Acceptance: chat usable end-to-end; no telemetry/event loss; narrow terminal usable; approvals policy-correct.

### Phase 3 — Settings registry + onboarding (P0)
1. **Settings registry** — new `src/config/settings-registry.ts` (name TBD)
   - Typed definitions: key,label,description,category,type,default,validation,options,sensitive,restartRequired.
   - Map to existing config stores; no duplicate store.
2. **Settings UI** — TUI settings screen/components
   - Render categories from registry; effective policy visible.
3. **Onboarding flow** — `src/cli/setup.ts` + TUI onboarding view
   - 4-step flow with distinct verification results and safe defaults.
4. **Migration/compat**
   - Existing config loads unchanged; new fields default safely.

Acceptance: fresh setup possible without YAML editing; existing installs keep config.

### Phase 4 — Agent/MCP capability surfacing (P1/P2)
1. Agent visibility screen backed by existing team/run/plan/tool events.
2. Per-agent permission constraints in team definition + loader/runner enforcement.
3. Opt-in worktree isolation via existing `WorktreeManager` (review-only diff, no auto-merge).
4. MCP lifecycle/auth/tool controls in Settings/Integrations.
5. LSP integration: separate design/PR (not in this slice).

Acceptance: no permission weakening; no auto-merge; isolated mode optional.

### Phase 5 — Hardening (P0)
- Regression tests: redirect, bounded error body, setup verification, model-switch context retention, permission gate.
- TUI tests: render/nav/keyboard/responsive/approval/tool expand.
- Manual scenarios: fresh install, existing config preserved, Ollama unavailable, 507 memory-admission, no-tool-calling model, auth fail, mid-session model switch, narrow terminal, MCP unavailable, denied approval stops safely.

## Test gate

- No code merge/claim of done without user-run test results.
- For each implementation PR/slice: run targeted tests, then user runs full relevant suite.
- Report commands and ask user to share `test-reports/`/output.

## Out of scope / explicitly excluded

- Bubble Tea/Ratatui migration.
- Agent/runtime rewrite.
- New configuration DB.
- >4 primary nav screens.
- Permanent agent-activity dashboard or decorative TUI chrome.
- Workflow marketplace, full LSP implementation (separate planning).
- Silent fallback behavior, plaintext secret persistence, auto-merge of worktrees.

## Open decisions (need confirmation before implementation)

1. Primary screen switch keys (`Ctrl+1..4` vs existing bindings) to avoid conflicts with current TUI shortcuts.
2. Where secondary panels render in narrow mode (overlay vs stacked) for best readability.
3. Whether onboarding runs automatically on first launch when no valid provider config exists, or only via explicit command/action.
4. Exact “tool-calling supported” verification method per provider (some endpoints do not expose capability cleanly) — must remain truthful (`supported/unsupported/unknown`).
