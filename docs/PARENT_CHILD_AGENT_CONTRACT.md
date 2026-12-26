# Parent-Child Agent Execution Contract

This document defines the runtime contract for delegated subagent execution (`delegate_task`) in Champ (`cli-rs/src/agent/subagents.rs`, `cli-rs/src/agent/runtime_lifecycle.rs`, `cli-rs/src/agent/budget.rs`).

## 1. Run States and Legal Transitions

Every delegated child run moves through `SubagentRunState`:

```text
Pending ──► Running ──► Completed
   │           ├──► Partial        (non-empty output captured before stop)
   │           ├──► Cancelled
   │           ├──► TimedOut
   │           ├──► BudgetExhausted
   │           ├──► PolicyDenied
   │           └──► Failed
   ├──► Cancelled                  (cancelled before execution started)
   ├──► PolicyDenied               (depth limit or policy resolver denial)
   ├──► TimedOut                   (parent deadline already expired)
   ├──► BudgetExhausted            (parent remaining budget exhausted)
   └──► Failed                     (policy load error / invalid model / lifecycle error)
```

Terminal states (`Completed`, `Partial`, `Cancelled`, `TimedOut`, `BudgetExhausted`, `PolicyDenied`, `Failed`) are **immutable**. Once entered, no further transition is permitted. Enforcement lives in `is_legal_subagent_transition(from, to)`.

## 2. Input, Result, Error, and Partial-Result Envelope

### Request (`SubagentRequest`)
- `role`, `task`, `read_only`, `permission_profile`, `max_iterations`, `model`, `depth`
- Policy & isolation fields: `session_policy_rules`, `allowed_tools`, `allowed_write_paths`, `ssh_target`
- Optional contract fields:
  - `budget: Option<RunBudget>` — clamped against the parent's remaining budget via `RunBudget::child_budget`.
  - `correlation: Option<SubagentCorrelation>` — links child run back to parent run/tool call/root task.

### Outcome (`SubagentOutcome`)
- `role`, `model`, `status`, `output` (preserved for backwards compatibility)
- `state: SubagentRunState`
- `stop_reason: StopReason` — distinguishes `Completed`, `UserCancelled`, `PolicyDenied`, `Timeout`, `BudgetExhausted`, `ProviderFailure`, and `Failed`.
- `correlation: Option<SubagentCorrelation>`
- `partial_output: Option<String>` — populated when a run terminates non-successfully after producing partial output.
- `error: Option<SubagentErrorEnvelope>` — `{ kind, message, retryable }`. A failure **always** carries an error envelope or non-`Completed` state so callers never confuse a failure with an empty successful result.
- `usage: Option<BudgetUsage>` — turns, tool calls, elapsed time, and optional token usage.

## 3. Deadline and Cancellation Propagation

- **Cancellation:** Each child acquires a `RuntimeLifecycle` created via `RuntimeLifecycle::for_subagent(parent_cancel)`.
  - Cancelling or closing the parent **deterministically cascades** to all live descendants.
  - Cancelling a child **does not** cancel its siblings or its parent.
- **Deadlines & Budgets:**
  - `effective_deadline(parent_deadline, child_max_duration)` returns the earlier of the two instants.
  - `RunBudget::child_budget(parent_used, requested)` clamps every limit (`max_turns`, `max_tool_calls`, `max_elapsed_secs`, `max_tokens`) to the parent's remaining allowance so nested delegation can never bypass parent limits.
- **Depth limit:** Delegation enforces `MAX_SUBAGENT_DEPTH = 3` (fail-closed).

## 4. Retry Rules

Retries are controlled by `SubagentRetryPolicy` (`max_retries`, `backoff_ms`) and `is_retryable_operation(tool_name)`:

- **Safe to retry:** idempotent read-only inspection tools (`read_file`, `list_files`, `grep_search`, `search_files`, `code_search`, `git_status`, `git_diff`, `git_log`, `lsp_hover`, `lsp_diagnostics`, `lsp_definition`, `lsp_references`).
- **Not safe to retry:** mutating or side-effecting operations (`write_file`, `edit_file`, `delete_file`, `run_command`, `bash`, `shell`, `delegate_task`, `git_commit`, `git_push`, or any unknown/MCP tool whose idempotency is not guaranteed).
- Retries **never** reset the active `BudgetTracker` or deadline.

## 5. Correlation Through Nested Delegation

`SubagentCorrelation` propagates:
- `run_id`: unique identifier for this child run.
- `parent_run_id`: identifier of the spawning parent run (if any).
- `parent_tool_call_id`: `call_id` of the `delegate_task` tool invocation.
- `root_task_id`: top-level task identifier preserved across arbitrary nesting depth.
- `depth`: delegation depth (`0` = top-level parent, `1..=MAX_SUBAGENT_DEPTH` = descendants).

Event delivery (`DelegatedAgentEvent::Started`, `Activity`, `Finished`) keys off the parent `call_id` and reports the exact `TerminalStatus` derived from `SubagentOutcome::state` / `stop_reason` (never collapsing failures or budget exhaustion into `Cancelled`).

## 6. Permission-Policy Resolver Reuse

Child execution reuses the existing `crate::policy_cmd::load_policy_layers_struct` and `evaluate_one` resolver directly:
- **No second policy system** is introduced.
- Policy load failures are **fail-closed** (`SubagentErrorKind::PolicyDenied`).
- `read_only` is monotonically stricter (`parent_read_only || req.read_only || req.permission_profile.read_only()`).
- `auto_approve` is monotonically stricter (`auto_approve && req.permission_profile.auto_approve()`).
- Session-scoped policy rules are inherited from the parent, while `session_id`, conversation messages, pending edits, plan items, background job ownership, and pending approval slots remain isolated.
