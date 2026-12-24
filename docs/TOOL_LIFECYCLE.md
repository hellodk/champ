# Unified Tool Lifecycle Contract

All Rust agent tool executions are orchestrated through a single lifecycle pipeline (`cli-rs/src/agent/tool_lifecycle.rs`), replacing ad-hoc per-path policy, hook, output, cancellation, and audit handling.

## Canonical Stages

Every tool invocation passes through seven stages in a fail-closed sequence:

1. **Authorize** — Runtime mode/allowlist gate (`check_runtime_tool_allowed`), followed by layered policy evaluation (`evaluate_effective_tool_policy`) on post-hook effective arguments and interactive/headless approval when `ASK`.
2. **PreHook** — `PreToolUse` operator hooks (may block, rewrite arguments, or inject context). Rewritten arguments are always re-evaluated against layered policy.
3. **Execute** — Tool-class-specific execution respecting cooperative cancellation (`CancelHandle`).
4. **PostHook** — `PostToolUse` operator hooks receiving execution outcome and output (may block or inject context).
5. **OutputProcess** — Prefix warnings (e.g. read-before-edit), hook context attachment, and context-window-aware output budgeting with spill-to-disk (`.champ/tool-outputs/`).
6. **Audit** — Hash-chained `.champ/audit.jsonl` record with policy label, terminal outcome (`ok`, `error`, `denied`, `cancelled`), scrubbed detail, and duration.
7. **Complete** — Terminal `ToolCallStatus` (`Succeeded`, `Failed`, `Cancelled`) and RAII cleanup of any pending approval state (`PendingApprovalTracker` / `PendingApprovalGuard`).

## Tool Class Contract Matrix

Authoritative definition: `ALL_CONTRACTS` in `cli-rs/src/agent/tool_lifecycle.rs`.

| Tool Class | Stages Enforced | Explicit Reviewed Exceptions / Constraints |
|---|---|---|
| `Ordinary` | All 7 | None. Standard built-in file, search, edit, git, shell, `todo_write`, `ask_user`, and SSH tools. |
| `ParallelRead` | All 7 | `parallel_read_allow_only` (`Authorize`): Only pre-verified read-only tools whose effective policy evaluates to `ALLOW` enter bounded parallel batches; interactive `ASK` prompts are disallowed in parallel mode and fall back to serial execution. |
| `Lsp` | All 7 | `lsp_cooperative_cancel` (`Execute`): LSP JSON-RPC calls receive `CancelHandle` directly so in-flight requests abort immediately on cancellation. |
| `McpPlugin` | All 7 | `mcp_no_advisory_bypass` (`Authorize`): External MCP tools always require explicit user `ALLOW` policy or interactive approval; untrusted server `readOnlyHint` annotations never bypass authorization. |
| `Subagent` | All 7 | `subagent_inherited_scope` (`Authorize`): Parent enforces `delegate_task` authorization and approval; child context inherits read-only mode, session policy rules, `allowed_tools`, `allowed_write_paths`, SSH target, and depth cap. |
| `Background` | All 7 | `background_owned_async_job` (`Execute`), `background_launch_audited_sync` (`Audit`), `background_handle_completion` (`Complete`): Background `run_terminal_cmd` launches an owner-scoped `JobManager` process and completes/audits the launch synchronously; subsequent output reads and kills are audited on their respective tool calls and terminated on owner shutdown. |

## Failure, Denial, and Cancellation Invariants

- **Pending approval cleanup**: `PendingApprovalTracker::register` returns a `PendingApprovalGuard` dropped immediately after approval resolution (including denial, cancellation, error, or panic). Batch abort also clears `ctx.pending_approvals`.
- **Terminal audit guarantee**: Runtime denials (`RUNTIME_DENY`), hook denials (`HOOK_DENY`, `POST_HOOK_DENY`), policy denials (`DENY`), approval denials (`ASK` / `denied`), policy load failures (`POLICY_ERROR`), execution errors (`error`), and pre-/mid-execution cancellations (`cancelled`) all record a terminal audit entry in `.champ/audit.jsonl`.
- **Batch cancellation**: When a batch is cancelled mid-flight, all remaining unexecuted tool calls record a terminal `cancelled` audit outcome via `record_cancelled_before_start`.
