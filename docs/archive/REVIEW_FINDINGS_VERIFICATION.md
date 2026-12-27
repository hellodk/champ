# Verification of previously unverified review findings (issue #260)

Seven findings were carried forward without verification. Each is recorded here
with file:line evidence from the current tree, its status, and the command that
re-checks it. No finding was closed on the strength of a document or a name.

| Finding | Status | Evidence |
| --- | --- | --- |
| `TeamRunner` enforces `maxDynamicAgents` | Verified — no defect | `src/agent/team-runner.ts:630` reads the cap; `:635` drops requests past it. Test: `src/agent/__tests__/dynamic-agent-graphs.test.ts:180`. |
| Token budgets and pause/resume | Verified — no defect | Budget warning/soft-stop at `src/agent/team-runner.ts:317-334`; pause gate at `:309-314`. Tests: `src/agent/__tests__/dynamic-agent-graphs.test.ts:154` (warning + skip), `src/agent/__tests__/team-runner-pause.test.ts:103`, `test/e2e/team-runner.test.ts:342`. |
| `--skill` one-shot wiring | Verified — no defect | `src/cli/args.ts:496` validates the name, `:598` rejects incompatible flags, `:662` selects the task; `src/cli.ts:2836-2860` rewrites it to `/<name>` and dispatches through `runSkillTurn`. Tests: `test/unit/cli/args.test.ts:351`, `test/unit/cli/skill-dispatch.test.ts:31`. |
| Redaction of session/audit sinks | **Confirmed defect — fixed** | Raw secrets reached `AuditLog.record` (`src/observability/audit-log.ts:111`) and `SessionLog.appendMessages` (`src/session/session-log.ts:429`). Both sinks now redact at the boundary: `audit-log.ts:121`, `session-log.ts:175,482,500` (messages, tool args, checkpoint summaries). Tests: `src/observability/__tests__/audit-log.test.ts` and `test/unit/session/session-log.test.ts` (redaction block). |
| Path traversal in `ToolRegistry.execute` | Not applicable at the registry layer — enforced in tools | The registry is tool-agnostic (`src/tools/registry.ts:279-413`). Every path-taking tool crosses the shared symlink-aware choke point `src/utils/workspace-path.ts:1-7` (`read-file.ts:72`, `create-file.ts:63`, `edit-file.ts:101`, `delete-file.ts:33`, `list-directory.ts:33`, `generate-doc.ts:58`, `headless/fs-tools.ts:109`). Tests: `test/unit/utils/workspace-path.test.ts` and the per-tool `should reject path traversal` cases. |
| Prompt guard on tool output | Verified — no defect | Central guard on every tool result before history: `src/agent/agent-controller.ts:1588-1599`; network tools additionally guard at `src/tools/fetch-url.ts:115-121` and `src/tools/web-search.ts:210-249`. Tests: `test/unit/agent/agent-controller.test.ts:804`, `test/unit/safety/prompt-guard.test.ts:117`, `test/unit/tools/web-workflow.test.ts:114`. |
| Budget-ledger concurrency | Verified — no defect | Exclusive lock with stale reclaim at `src/config/budget-ledger.ts:42-74`, atomic temp-file rename at `:97-104`. New cross-process test at `test/unit/config/budget-persistence.test.ts:94` (4 processes × 25 increments → 100, no lost writes). |

## Re-check commands

```bash
pnpm exec vitest run --config vitest.config.ts \
  src/agent/__tests__/dynamic-agent-graphs.test.ts \
  src/agent/__tests__/team-runner-pause.test.ts \
  test/e2e/team-runner.test.ts \
  test/unit/cli/args.test.ts \
  test/unit/cli/skill-dispatch.test.ts \
  src/observability/__tests__/audit-log.test.ts \
  test/unit/session/session-log.test.ts \
  test/unit/utils/workspace-path.test.ts \
  test/unit/tools/registry.test.ts \
  test/unit/agent/agent-controller.test.ts \
  test/unit/safety/prompt-guard.test.ts \
  test/unit/config/budget-persistence.test.ts
```

The full unit suite is the merge gate and is run separately; these targeted
files only cover the seven findings above.
