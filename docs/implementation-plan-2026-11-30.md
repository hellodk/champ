# Champ — Reliability and Security Implementation Plan (2026-11-30)

Baseline: `master` at `f48b96f` (upstream `a693f36` differs only by version bump).
This plan records the defects found by source inspection and the fixes to be applied.
No work is complete until a regression test exercises the stated contract.

## Definitions used in this plan

- **Interactive TUI** — full-screen terminal interface with a prompt, live streaming output, mouse/keyboard navigation and interactive approval dialogs. A human is present.
- **Headless mode** — one-shot invocation with no TTY and no human present. Every action that needs approval must fail closed unless the session was explicitly granted autonomous approval.
- **JSON mode** — machine-readable output, one JSON object per line, for piping into other tools. No styling, no interactive prompts; approval must be resolved by policy or fail closed.

These are runtime modes of Champ's CLI. They are not characteristics of any other product.

## P0 — correctness and security

| ID | Defect | Fix | Test gate |
|----|--------|-----|-----------|
| P0-1 | `AgentController` stores `tool_call_start` with empty arguments and never consumes `tool_call_delta`; native tool calls execute with `{}` | Add an in-flight map keyed by call ID; append `argumentsDelta`; parse/validate at `tool_call_end`; execute only reconstructed calls | Fragmented Claude args, fragmented OpenAI args, two interleaved calls, malformed JSON |
| P0-2 | A policy `ALLOW` downgrades a supervised profile's `ASK` to no approval | Combine gates: `DENY` wins, `ASK` from profile or policy always prompts, `ALLOW` can only override a *default* ask | Supervised + policy ALLOW, supervised team agent, read-only team agent |
| P0-3 | Webview "Run in Terminal" uses raw `spawn("bash")` with full env, bypassing policy, backend, audit and Git safety | Remove the raw spawn; route through `ToolRegistry` + `ExecutionBackend` with an explicit isolation report | Command policy denied, local backend vs isolated backend, process-tree termination |
| P0-4 | `revertFileEdit` accepts absolute paths and writes without containment or content verification | Resolve through `resolveInWorkspace()`; verify current content matches expected post-edit hash before restoring | Absolute path traversal, symlink escape, subsequent human edit conflict |
| P0-5 | Team agents receive no policy, `sessionPolicy`, `onBeforeMutation`, `executionBackend` or staged-edit context | Pass one immutable execution context to every surface; enforce profile independently of team mode | Supervised policy requires approval for file modification from chat, CLI, team, server |

## P1 — reliability

| ID | Defect | Fix | Test gate |
|----|--------|-----|-----------|
| P1-1 | Team checkpoints: corrupt files marked complete, alphabetical restore order, non-atomic writes | Monotonic journal, atomic writes with checksums, completion only after validated persistence | Corrupt checkpoint, interrupted restore, ordering |
| P1-2 | Team DAG runs downstream agents after upstream failure | Gate on upstream success; expose block reason; add `partial`/`budget_exhausted` terminal status | Failed dependency, budget exhaustion |
| P1-3 | Workspace checkpoints can report success with partial capture; restore drops records after partial failure | Explicit `complete/partial/failed` result; fail closed when a mutation requires full capture | Partial capture, interrupted restore |
| P1-4 | `create_file` / `delete_file` write directly while `edit_file` stages; flush ignores concurrent human edits | One mutation transaction with original-state verification across all three | Edit then delete, cancellation, concurrent human modification |
| P1-5 | Provider adapters inconsistent: Gemini uses call ID as function name; Ollama drops native tool history; fallback concatenates partial answers; tool loop uses one accumulator | Conform every adapter to one tool-call contract; fallback only before first committed delta | Provider conformance suite: single, multiple, interleaved, malformed, retry, repeated turns |
| P1-6 | RAG re-index deletes before embedding; failed chunks counted as success; cache identity incomplete; no timeouts; dimension mismatch tolerated | Generate then atomically replace; structured result; provider+endpoint+model+dim cache key; bounded fetch; reject mismatched vectors | Embedding failure during reindex, same model ID at two endpoints, dimension mismatch |
| P1-7 | New Chat can execute queued messages; streamed chunks trimmed; diff panel keeps stale hunk state | Session generation IDs; preserve whitespace; batch IDs with host-confirmed hunk state | New chat with queued requests, whitespace preservation, new edit batch to same file |
| P1-8 | OTLP trace/span IDs derived from `runId` | Generate valid random hex IDs with explicit correlation mapping | Valid OTLP identifiers |
| P1-9 | Read-only tool names use hyphens; registered names use underscores | Use registered names; bounded parallel reads | Parallel read calls |
| P1-10 | Filesystem path validation doc overstated the implementation | Use accurate wording: paths are resolved with `realpath` and checked with symlink-aware containment; there is no syntax-tree parsing | Documentation check |

## P2 — follow-on work

- Execution Control Centre: model/provider, routing decision, TTFT, context utilisation, isolation level, network policy, policy decision, tool history, retry/fallback chain, full session→run→agent→model→tool→policy→execution trace.
- Team Control Centre: live DAG, per-agent model/token/cost, tool history, block reasons, resume controls, shared memory, files changed, checkpoint integrity.
- Diff review: side-by-side and unified views, hunk-level review, conflict detection, keyboard navigation, host-confirmed acceptance.
- Provider intelligence: discovered vs *verified* capability, tool-call benchmark results, endpoint health, last successful inference.
- RAG health: attempted/indexed/failed chunks, freshness, rebuild, retrieved-chunk inspection.
- Central policy distribution and audit export.

## Order of execution

1. P0-1 → P0-5
2. P1-5 → P1-6 → P1-1 → P1-2 → P1-3 → P1-4
3. P1-7 → P1-8 → P1-9 → P1-10
4. P2 items, separately reviewable

## Verification

Unit tests: `pnpm exec vitest run --config vitest.config.ts`
Reports: `test-reports/unit/results.xml`, `test-reports/unit/coverage.json`
CI runs the full suite; each fix adds a focused regression test first.

## Repository hygiene

No references to other coding-agent products are permitted in documentation or source comments.
The single known reference in `docs/IMPLEMENTATION_PLAN.md` is removed.
