# Runtime Lifecycle Contracts

This document defines the shared runtime lifecycle contract implemented in
[`cli-rs/src/agent/runtime_lifecycle.rs`](../cli-rs/src/agent/runtime_lifecycle.rs) and adopted
across CLI, TUI/REPL, NDJSON RPC, HTTP/SSE server, and native subagent boundaries.

## Interface Ownership & Lifetime Matrix

| Interface | Session Identity Ownership | Pending Approval Ownership | Cancellation Scope | Terminal Statuses |
|---|---|---|---|---|
| **CLI** (`champ "<task>"`) | Optional `--session <id>` passed by caller; single-turn process lifetime | Inline TTY prompt or `--yes` / permission profile; none in headless `--json` | Turn `CancelHandle` owned by `RuntimeLifecycle`; closed when command exits | `completed`, `cancelled`, `failed`, `closed` |
| **TUI / REPL** (`champ --tui`, `--repl`) | Long-lived interactive `AgentRuntimeContext` session (mutable via `/session`) | UI modal / REPL prompt; auto-denied on Ctrl+C, Ctrl+D, or exit | Ctrl+C cancels active turn (session remains reusable); Ctrl+D / `/quit` closes lifecycle | `completed`, `cancelled`, `failed`, `closed` |
| **RPC** (`champ --rpc`) | Long-lived NDJSON session (`--session` or generated `rust_<ms>`) | Single active token-scoped slot in `RuntimeLifecycle`; auto-denied on `abort`, EOF, or turn end | `abort` cancels active turn (session remains reusable); EOF calls `close()` and awaits worker + `ctx.shutdown()` | `completed`, `cancelled`, `failed`, `closed` |
| **HTTP Server** (`champ server`) | Per-session slot keyed by validated `sessionId`, serialized by `SessionLeaseRegistry` and LRU-evicted | Non-interactive (policy / `--permission-profile`) | `POST /v1/sessions/:id/abort` cancels active turn; `DELETE /v1/sessions/:id` or eviction calls `close()` + `ctx.shutdown()` | `completed`, `cancelled`, `failed`, `closed` |
| **Subagent** (`delegate_task`) | Intentionally isolated (`session_id = None`); never writes to parent session log | Headless/isolated; never shares parent approval slot | Child `CancelHandle` derived from parent turn; parent cancel/close cascades to child, child cancel does not affect parent | `completed`, `cancelled`, `failed`, `closed` |

## Canonical Actions & Transitions

All interfaces map equivalent actions to the same `RuntimeLifecycle` transitions:

- **`begin_turn()`**: Transitions `Idle -> Busy` and returns an RAII `TurnLifecycleGuard`. Rejects with `LifecycleError::Busy` if a turn is already active, or `LifecycleError::Closed` if closed.
- **`approve(token)` / `deny(token)`**: Resolves the active pending approval slot (`AwaitingApproval -> Busy`). If `token` is supplied and does not match, returns `ApprovalError::TokenMismatch` without dropping the pending slot.
- **`cancel()`**: Sets the turn cancellation token and legacy abort flag, denies and clears any pending approval, and propagates cancellation to all live child lifecycles. The parent session remains reusable once the active turn finishes.
- **`close()`**: Permanently transitions to `TerminalStatus::Closed`, cancels both session and turn tokens, denies and clears any pending approval, clears `busy`, and closes all live child lifecycles.
- **Guard Drop**: Dropping `TurnLifecycleGuard` without calling `finish(...)` always clears `busy`, denies any stale pending approval, and records `Cancelled` (if cancelled) or `Failed`, preventing leaked busy/pending state on panic or early return.

## Subagent Inheritance vs. Isolation

Defined canonically by `SUBAGENT_ISOLATION_CONTRACT` in `runtime_lifecycle.rs`:

- **Inherited from parent**:
  - `workspace`
  - `endpoint_or_model_override`
  - `read_only_monotonic` (`parent_read_only || req.read_only`)
  - `auto_approve`
  - `session_policy_rules`
  - `allowed_tools` and `allowed_write_paths`
  - `ssh_target`
  - `parent_cancel_propagation` (via `CancelHandle::child()`)
- **Intentionally isolated in subagent**:
  - `session_id` (always `None`; subagents do not mutate parent session logs)
  - `conversation_messages`
  - `pending_edits_and_checkpoints`
  - `plan_items`
  - `background_job_owner_id` (child background jobs are killed during child `ctx.shutdown().await`)
  - `pending_approval_slot`
  - `child_local_cancellation` (cancelling a child never cancels its parent or siblings)
