//! Unified tool lifecycle contract and shared execution orchestrator.
//!
//! Every tool execution path in the Rust agent (ordinary built-ins, parallel
//! read-only batches, LSP, MCP/plugin tools, delegated subagents, and
//! background terminal jobs) is governed by an explicit lifecycle contract
//! covering seven canonical stages:
//!
//! 1. `Authorize`     — runtime allowlist/read-only gate + layered policy + approval
//! 2. `PreHook`       — `PreToolUse` operator hooks (may block, rewrite args, add context)
//! 3. `Execute`       — tool-class-specific execution respecting cancellation
//! 4. `OutputProcess` — warnings, hook context attachment, and output budgeting/spill
//! 5. `PostHook`      — `PostToolUse` operator hooks (may block or add context)
//! 6. `Audit`         — hash-chained `.champ/audit.jsonl` terminal record
//! 7. `Complete`      — terminal `ToolCallStatus` + pending-approval cleanup
//!
//! Any semantic variation for a tool class is declared explicitly in
//! [`ALL_CONTRACTS`] with a machine-readable code and rationale.

use std::collections::BTreeSet;
use std::future::Future;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::tool_preview::{build_tool_preview_with_owns, request_tool_approval, ApprovalRequest};
use super::tools;
use super::turn_state::ToolCallStatus;
use crate::audit_log;
use crate::cancel::CancelHandle;
use crate::hooks::{run_tool_hooks, run_tool_hooks_with_outcome, HookEvent};
use crate::lsp_manager::LspManager;
use crate::policy_cmd::{
    evaluate_effective_tool_policy, is_session_cacheable_ask, load_policy_layers_struct, PolicyRule,
};

/// Canonical classification of tool execution paths.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolClass {
    Ordinary,
    ParallelRead,
    Lsp,
    McpPlugin,
    Subagent,
    Background,
}

impl ToolClass {
    pub const ALL: [ToolClass; 6] = [
        ToolClass::Ordinary,
        ToolClass::ParallelRead,
        ToolClass::Lsp,
        ToolClass::McpPlugin,
        ToolClass::Subagent,
        ToolClass::Background,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ordinary => "ordinary",
            Self::ParallelRead => "parallel_read",
            Self::Lsp => "lsp",
            Self::McpPlugin => "mcp_plugin",
            Self::Subagent => "subagent",
            Self::Background => "background",
        }
    }
}

/// Canonical stages in the unified tool lifecycle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LifecycleStage {
    Authorize,
    PreHook,
    Execute,
    OutputProcess,
    PostHook,
    Audit,
    Complete,
}

impl LifecycleStage {
    pub const ALL: [LifecycleStage; 7] = [
        LifecycleStage::Authorize,
        LifecycleStage::PreHook,
        LifecycleStage::Execute,
        LifecycleStage::OutputProcess,
        LifecycleStage::PostHook,
        LifecycleStage::Audit,
        LifecycleStage::Complete,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Authorize => "authorize",
            Self::PreHook => "pre_hook",
            Self::Execute => "execute",
            Self::OutputProcess => "output_process",
            Self::PostHook => "post_hook",
            Self::Audit => "audit",
            Self::Complete => "complete",
        }
    }
}

/// Enforcement rule for a single lifecycle stage on a given [`ToolClass`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StageRule {
    /// Stage is unconditionally required with standard semantics.
    Required,
    /// Stage is required, with an explicit reviewed semantic constraint/exception.
    RequiredWithException {
        code: &'static str,
        rationale: &'static str,
    },
    /// Stage is explicitly exempt for this class (must have a reviewed rationale).
    Exempt {
        code: &'static str,
        rationale: &'static str,
    },
}

impl StageRule {
    pub fn is_enforced(self) -> bool {
        !matches!(self, Self::Exempt { .. })
    }

    pub fn exception_detail(self) -> Option<(&'static str, &'static str)> {
        match self {
            Self::Required => None,
            Self::RequiredWithException { code, rationale } | Self::Exempt { code, rationale } => {
                Some((code, rationale))
            }
        }
    }
}

/// Declarative lifecycle contract for a single [`ToolClass`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ToolLifecycleContract {
    pub class: ToolClass,
    pub authorize: StageRule,
    pub pre_hook: StageRule,
    pub execute: StageRule,
    pub output_process: StageRule,
    pub post_hook: StageRule,
    pub audit: StageRule,
    pub complete: StageRule,
}

impl ToolLifecycleContract {
    pub fn rule_for(&self, stage: LifecycleStage) -> StageRule {
        match stage {
            LifecycleStage::Authorize => self.authorize,
            LifecycleStage::PreHook => self.pre_hook,
            LifecycleStage::Execute => self.execute,
            LifecycleStage::OutputProcess => self.output_process,
            LifecycleStage::PostHook => self.post_hook,
            LifecycleStage::Audit => self.audit,
            LifecycleStage::Complete => self.complete,
        }
    }

    pub fn exceptions(&self) -> Vec<(LifecycleStage, &'static str, &'static str)> {
        LifecycleStage::ALL
            .into_iter()
            .filter_map(|stage| {
                self.rule_for(stage)
                    .exception_detail()
                    .map(|(code, rationale)| (stage, code, rationale))
            })
            .collect()
    }
}

/// Authoritative lifecycle contract table for every tool class.
pub const ALL_CONTRACTS: [ToolLifecycleContract; 6] = [
    ToolLifecycleContract {
        class: ToolClass::Ordinary,
        authorize: StageRule::Required,
        pre_hook: StageRule::Required,
        execute: StageRule::Required,
        output_process: StageRule::Required,
        post_hook: StageRule::Required,
        audit: StageRule::Required,
        complete: StageRule::Required,
    },
    ToolLifecycleContract {
        class: ToolClass::ParallelRead,
        authorize: StageRule::RequiredWithException {
            code: "parallel_read_allow_only",
            rationale: "Only pre-verified read-only tools whose effective policy evaluates to ALLOW enter parallel execution; interactive ASK prompts are disallowed in parallel batches and fall back to serial execution.",
        },
        pre_hook: StageRule::Required,
        execute: StageRule::Required,
        output_process: StageRule::Required,
        post_hook: StageRule::Required,
        audit: StageRule::Required,
        complete: StageRule::Required,
    },
    ToolLifecycleContract {
        class: ToolClass::Lsp,
        authorize: StageRule::Required,
        pre_hook: StageRule::Required,
        execute: StageRule::RequiredWithException {
            code: "lsp_cooperative_cancel",
            rationale: "LSP JSON-RPC calls receive the active CancelHandle directly so in-flight requests abort immediately on cancellation.",
        },
        output_process: StageRule::Required,
        post_hook: StageRule::Required,
        audit: StageRule::Required,
        complete: StageRule::Required,
    },
    ToolLifecycleContract {
        class: ToolClass::McpPlugin,
        authorize: StageRule::RequiredWithException {
            code: "mcp_no_advisory_bypass",
            rationale: "External MCP tools always require explicit user ALLOW policy or interactive approval; untrusted server readOnlyHint annotations never bypass authorization.",
        },
        pre_hook: StageRule::Required,
        execute: StageRule::Required,
        output_process: StageRule::Required,
        post_hook: StageRule::Required,
        audit: StageRule::Required,
        complete: StageRule::Required,
    },
    ToolLifecycleContract {
        class: ToolClass::Subagent,
        authorize: StageRule::RequiredWithException {
            code: "subagent_inherited_scope",
            rationale: "Parent enforces delegate_task authorization and approval; child context inherits read-only mode, session policy rules, allowed_tools, allowed_write_paths, SSH target, and recursion depth cap.",
        },
        pre_hook: StageRule::Required,
        execute: StageRule::Required,
        output_process: StageRule::Required,
        post_hook: StageRule::Required,
        audit: StageRule::Required,
        complete: StageRule::Required,
    },
    ToolLifecycleContract {
        class: ToolClass::Background,
        authorize: StageRule::Required,
        pre_hook: StageRule::Required,
        execute: StageRule::RequiredWithException {
            code: "background_owned_async_job",
            rationale: "Background run_terminal_cmd launches an owner-scoped JobManager process and returns a job handle immediately; child process lifetime is bounded by owner shutdown or kill_terminal_job.",
        },
        output_process: StageRule::Required,
        post_hook: StageRule::Required,
        audit: StageRule::RequiredWithException {
            code: "background_launch_audited_sync",
            rationale: "Audit records the launch/control invocation synchronously; subsequent job reads and kills are audited on their respective tool calls.",
        },
        complete: StageRule::RequiredWithException {
            code: "background_handle_completion",
            rationale: "Completion marks the launch/control invocation terminal while the detached job continues running under JobManager ownership.",
        },
    },
];

/// Look up the lifecycle contract for a tool class.
pub fn contract_for(class: ToolClass) -> &'static ToolLifecycleContract {
    match class {
        ToolClass::Ordinary => &ALL_CONTRACTS[0],
        ToolClass::ParallelRead => &ALL_CONTRACTS[1],
        ToolClass::Lsp => &ALL_CONTRACTS[2],
        ToolClass::McpPlugin => &ALL_CONTRACTS[3],
        ToolClass::Subagent => &ALL_CONTRACTS[4],
        ToolClass::Background => &ALL_CONTRACTS[5],
    }
}

/// Classify a tool invocation into its [`ToolClass`].
pub fn classify_tool(
    name: &str,
    args: &Value,
    is_mcp: bool,
    is_plugin: bool,
    is_parallel_read: bool,
) -> ToolClass {
    if is_parallel_read {
        return ToolClass::ParallelRead;
    }
    if LspManager::is_lsp_tool(name) {
        return ToolClass::Lsp;
    }
    if name == "delegate_task" {
        return ToolClass::Subagent;
    }
    if is_mcp || is_plugin {
        return ToolClass::McpPlugin;
    }
    let is_bg_launch = name == "run_terminal_cmd"
        && args
            .get("background")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
    if is_bg_launch
        || matches!(
            name,
            "list_terminal_jobs" | "read_terminal_job" | "kill_terminal_job"
        )
    {
        return ToolClass::Background;
    }
    ToolClass::Ordinary
}

/// Thread-safe tracker for in-flight tool approvals.
///
/// Paired with [`PendingApprovalGuard`] so every approval request removes its
/// pending ID on completion, denial, error, cancellation, or panic.
#[derive(Debug, Default, Clone)]
pub struct PendingApprovalTracker {
    pending_ids: Arc<Mutex<BTreeSet<String>>>,
}

impl PendingApprovalTracker {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(&self, call_id: impl Into<String>) -> PendingApprovalGuard {
        let id = call_id.into();
        self.pending_ids
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id.clone());
        PendingApprovalGuard {
            pending_ids: Arc::clone(&self.pending_ids),
            call_id: id,
        }
    }

    pub fn clear(&self) {
        self.pending_ids
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
    }

    pub fn pending_ids(&self) -> Vec<String> {
        self.pending_ids
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .cloned()
            .collect()
    }

    pub fn is_empty(&self) -> bool {
        self.pending_ids
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_empty()
    }
}

/// RAII guard that removes a pending approval ID on drop.
pub struct PendingApprovalGuard {
    pending_ids: Arc<Mutex<BTreeSet<String>>>,
    call_id: String,
}

impl Drop for PendingApprovalGuard {
    fn drop(&mut self) {
        self.pending_ids
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.call_id);
    }
}

/// Input parameters for a unified tool lifecycle invocation.
pub struct ToolInvocation<'a> {
    pub call_id: &'a str,
    pub tool_name: &'a str,
    pub args: &'a Value,
    pub class: ToolClass,
    pub workspace: &'a Path,
    pub session_policy_rules: &'a [PolicyRule],
    pub headless: bool,
    pub auto_approve: bool,
    pub requires_approval: bool,
    pub output_budget: Option<usize>,
    pub cancel: Option<CancelHandle>,
    pub pending_approvals: &'a PendingApprovalTracker,
    pub allowed_write_paths: Option<&'a [String]>,
}

/// Terminal outcome produced by [`run_tool_lifecycle`].
#[derive(Debug, Clone)]
pub struct ToolLifecycleOutcome {
    pub call_id: String,
    pub tool_name: String,
    pub class: ToolClass,
    pub status: ToolCallStatus,
    pub policy_decision: String,
    pub effective_args: Value,
    pub output: String,
    pub raw_result: Result<String, String>,
    pub duration_ms: u64,
    pub stages_executed: Vec<LifecycleStage>,
}

impl ToolLifecycleOutcome {
    pub fn ok(&self) -> bool {
        self.status == ToolCallStatus::Succeeded
    }

    pub fn into_batch_pair(self) -> (bool, String) {
        (self.ok(), self.output)
    }
}

/// Apply standard output processing: optional prefix warning, hook context
/// attachment, and output budgeting with spill-to-disk.
pub fn process_tool_output(
    workspace: &Path,
    call_id: &str,
    raw_output: String,
    prefix_warning: Option<&str>,
    hook_context: &str,
    output_budget: Option<usize>,
) -> String {
    let mut combined = match prefix_warning {
        Some(w) if !w.is_empty() => format!("{w}{raw_output}"),
        _ => raw_output,
    };
    if !hook_context.is_empty() {
        if !combined.ends_with('\n') && !combined.is_empty() {
            combined.push('\n');
        }
        combined.push_str(&format!("[hook context]\n{hook_context}\n"));
    }
    let scrubbed = crate::security::scrub_secrets_unbounded(&combined);
    if let Some(budget) = output_budget {
        let budgeted =
            tools::budget_tool_output_with_spill(Some(workspace), call_id, &scrubbed, budget);
        crate::security::screen_untrusted_tool_output(&budgeted)
    } else {
        crate::security::screen_untrusted_tool_output(&scrubbed)
    }
}

/// Record a terminal cancelled outcome for a queued tool call that never started
/// because its batch was aborted.
pub fn record_cancelled_before_start(
    workspace: &Path,
    call_id: &str,
    tool_name: &str,
    class: ToolClass,
    args: &Value,
) -> ToolLifecycleOutcome {
    audit_log::record_tool_with_duration(
        workspace,
        tool_name,
        "CANCELLED",
        "cancelled",
        Some("cancelled before execution"),
        Some(0),
    );
    ToolLifecycleOutcome {
        call_id: call_id.to_string(),
        tool_name: tool_name.to_string(),
        class,
        status: ToolCallStatus::Cancelled,
        policy_decision: "CANCELLED".to_string(),
        effective_args: args.clone(),
        output: "error: cancelled".to_string(),
        raw_result: Err("cancelled".to_string()),
        duration_ms: 0,
        stages_executed: vec![LifecycleStage::Audit, LifecycleStage::Complete],
    }
}

/// Execute a single tool call through the unified lifecycle pipeline.
///
/// Guarantees:
/// - Runtime authorization, `PreToolUse` hooks, layered policy, and approval
///   checks execute in a consistent, fail-closed order.
/// - Every terminal path (success, error, denial, cancellation) emits an audit
///   entry and a terminal [`ToolCallStatus`].
/// - Any pending approval registered during `ASK` is cleared via RAII before
///   this function returns.
pub async fn run_tool_lifecycle<'a, F, Fut>(
    inv: ToolInvocation<'a>,
    runtime_auth: Result<(), String>,
    approve: Option<&mut (dyn FnMut(&ApprovalRequest) -> bool + Send)>,
    prefix_warning: Option<String>,
    executor: F,
) -> ToolLifecycleOutcome
where
    F: FnOnce(Value) -> Fut,
    Fut: Future<Output = Result<String, String>>,
{
    let _contract = contract_for(inv.class);
    let mut stages = Vec::with_capacity(LifecycleStage::ALL.len());

    let is_cancelled = || inv.cancel.as_ref().is_some_and(|c| c.is_cancelled());

    if is_cancelled() {
        return record_cancelled_before_start(
            inv.workspace,
            inv.call_id,
            inv.tool_name,
            inv.class,
            inv.args,
        );
    }

    // Stage 1a: Runtime authorization gate (read-only mode, allowed_tools, MCP/plugin trust).
    stages.push(LifecycleStage::Authorize);
    if let Err(reason) = runtime_auth {
        audit_log::record_tool_with_duration(
            inv.workspace,
            inv.tool_name,
            "RUNTIME_DENY",
            "denied",
            Some(&reason),
            Some(0),
        );
        stages.push(LifecycleStage::Audit);
        stages.push(LifecycleStage::Complete);
        return ToolLifecycleOutcome {
            call_id: inv.call_id.to_string(),
            tool_name: inv.tool_name.to_string(),
            class: inv.class,
            status: ToolCallStatus::Failed,
            policy_decision: "RUNTIME_DENY".to_string(),
            effective_args: inv.args.clone(),
            output: format!("error: {reason}"),
            raw_result: Err(reason),
            duration_ms: 0,
            stages_executed: stages,
        };
    }

    // Stage 2: PreToolUse operator hooks (may block, rewrite args, or add context).
    stages.push(LifecycleStage::PreHook);
    let pre = run_tool_hooks(
        HookEvent::PreToolUse,
        inv.tool_name,
        inv.args,
        inv.workspace,
    )
    .await;
    if let Some(reason) = pre.blocked {
        audit_log::record_tool_with_duration(
            inv.workspace,
            inv.tool_name,
            "HOOK_DENY",
            "denied",
            Some(&reason),
            Some(0),
        );
        stages.push(LifecycleStage::Audit);
        stages.push(LifecycleStage::Complete);
        return ToolLifecycleOutcome {
            call_id: inv.call_id.to_string(),
            tool_name: inv.tool_name.to_string(),
            class: inv.class,
            status: ToolCallStatus::Failed,
            policy_decision: "HOOK_DENY".to_string(),
            effective_args: inv.args.clone(),
            output: format!("error: {reason}"),
            raw_result: Err(reason),
            duration_ms: 0,
            stages_executed: stages,
        };
    }
    let effective_args = pre.updated_args.unwrap_or_else(|| inv.args.clone());

    // Stage 1b: Layered policy + approval evaluation on effective_args (fail-closed).
    let layers = match load_policy_layers_struct(inv.workspace, None) {
        Ok(l) => l.with_session_rules(inv.session_policy_rules),
        Err(err) => {
            audit_log::record_tool_with_duration(
                inv.workspace,
                inv.tool_name,
                "POLICY_ERROR",
                "error",
                Some(&err),
                Some(0),
            );
            stages.push(LifecycleStage::Audit);
            stages.push(LifecycleStage::Complete);
            return ToolLifecycleOutcome {
                call_id: inv.call_id.to_string(),
                tool_name: inv.tool_name.to_string(),
                class: inv.class,
                status: ToolCallStatus::Failed,
                policy_decision: "POLICY_ERROR".to_string(),
                effective_args,
                output: format!("error: {err}"),
                raw_result: Err(err),
                duration_ms: 0,
                stages_executed: stages,
            };
        }
    };

    let eval = evaluate_effective_tool_policy(
        &layers,
        Some(inv.workspace),
        inv.tool_name,
        &effective_args,
        inv.requires_approval,
        inv.headless,
        inv.auto_approve,
    );

    if eval.decision == "DENY" {
        audit_log::record_tool_with_duration(
            inv.workspace,
            inv.tool_name,
            "DENY",
            "denied",
            Some(&eval.reason),
            Some(0),
        );
        stages.push(LifecycleStage::Audit);
        stages.push(LifecycleStage::Complete);
        return ToolLifecycleOutcome {
            call_id: inv.call_id.to_string(),
            tool_name: inv.tool_name.to_string(),
            class: inv.class,
            status: ToolCallStatus::Failed,
            policy_decision: "DENY".to_string(),
            effective_args,
            output: format!("error: {}", eval.reason),
            raw_result: Err(eval.reason),
            duration_ms: 0,
            stages_executed: stages,
        };
    }

    if eval.decision == "ASK" {
        let approval_guard = inv.pending_approvals.register(inv.call_id);
        if is_cancelled() {
            drop(approval_guard);
            let reason = "cancelled while awaiting approval".to_string();
            audit_log::record_tool_with_duration(
                inv.workspace,
                inv.tool_name,
                "ASK",
                "cancelled",
                Some(&reason),
                Some(0),
            );
            stages.push(LifecycleStage::Audit);
            stages.push(LifecycleStage::Complete);
            return ToolLifecycleOutcome {
                call_id: inv.call_id.to_string(),
                tool_name: inv.tool_name.to_string(),
                class: inv.class,
                status: ToolCallStatus::Cancelled,
                policy_decision: "ASK".to_string(),
                effective_args,
                output: "error: cancelled".to_string(),
                raw_result: Err("cancelled".to_string()),
                duration_ms: 0,
                stages_executed: stages,
            };
        }

        let preview = build_tool_preview_with_owns(
            inv.workspace,
            inv.tool_name,
            &effective_args,
            inv.allowed_write_paths,
        );
        let cacheable = is_session_cacheable_ask(
            &layers,
            Some(inv.workspace),
            inv.tool_name,
            &effective_args,
            &eval,
        );
        let req = ApprovalRequest::new(inv.tool_name, &effective_args, &eval.reason, preview)
            .with_session_cache(cacheable);
        let allowed = request_tool_approval(inv.headless, approve, &req);
        drop(approval_guard);

        if is_cancelled() {
            let reason = "cancelled while awaiting approval".to_string();
            audit_log::record_tool_with_duration(
                inv.workspace,
                inv.tool_name,
                "ASK",
                "cancelled",
                Some(&reason),
                Some(0),
            );
            stages.push(LifecycleStage::Audit);
            stages.push(LifecycleStage::Complete);
            return ToolLifecycleOutcome {
                call_id: inv.call_id.to_string(),
                tool_name: inv.tool_name.to_string(),
                class: inv.class,
                status: ToolCallStatus::Cancelled,
                policy_decision: "ASK".to_string(),
                effective_args,
                output: "error: cancelled".to_string(),
                raw_result: Err("cancelled".to_string()),
                duration_ms: 0,
                stages_executed: stages,
            };
        }

        if !allowed {
            let reason = format!("approval required for {} ({})", inv.tool_name, eval.reason);
            audit_log::record_tool_with_duration(
                inv.workspace,
                inv.tool_name,
                "ASK",
                "denied",
                Some(&reason),
                Some(0),
            );
            stages.push(LifecycleStage::Audit);
            stages.push(LifecycleStage::Complete);
            return ToolLifecycleOutcome {
                call_id: inv.call_id.to_string(),
                tool_name: inv.tool_name.to_string(),
                class: inv.class,
                status: ToolCallStatus::Failed,
                policy_decision: "ASK".to_string(),
                effective_args,
                output: format!("error: {reason}"),
                raw_result: Err(reason),
                duration_ms: 0,
                stages_executed: stages,
            };
        }
    }

    if is_cancelled() {
        let reason = "cancelled before execution".to_string();
        audit_log::record_tool_with_duration(
            inv.workspace,
            inv.tool_name,
            &eval.decision,
            "cancelled",
            Some(&reason),
            Some(0),
        );
        stages.push(LifecycleStage::Audit);
        stages.push(LifecycleStage::Complete);
        return ToolLifecycleOutcome {
            call_id: inv.call_id.to_string(),
            tool_name: inv.tool_name.to_string(),
            class: inv.class,
            status: ToolCallStatus::Cancelled,
            policy_decision: eval.decision,
            effective_args,
            output: "error: cancelled".to_string(),
            raw_result: Err("cancelled".to_string()),
            duration_ms: 0,
            stages_executed: stages,
        };
    }

    // Stage 3: Execute tool-class implementation.
    stages.push(LifecycleStage::Execute);
    let started = Instant::now();
    let run_result = executor(effective_args.clone()).await;
    let duration_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    let cancelled_during_exec = is_cancelled() && run_result.is_err();

    // Stage 4: PostToolUse operator hooks.
    stages.push(LifecycleStage::PostHook);
    let post = run_tool_hooks_with_outcome(
        HookEvent::PostToolUse,
        inv.tool_name,
        &effective_args,
        inv.workspace,
        run_result.as_ref().ok().map(|s| s.as_str()),
        Some(run_result.is_ok()),
    )
    .await;

    // Stage 5 & 6: OutputProcess + Audit + Complete.
    if let Some(reason) = post.blocked {
        audit_log::record_tool_with_duration(
            inv.workspace,
            inv.tool_name,
            "POST_HOOK_DENY",
            "denied",
            Some(&reason),
            Some(duration_ms),
        );
        stages.push(LifecycleStage::OutputProcess);
        stages.push(LifecycleStage::Audit);
        stages.push(LifecycleStage::Complete);
        return ToolLifecycleOutcome {
            call_id: inv.call_id.to_string(),
            tool_name: inv.tool_name.to_string(),
            class: inv.class,
            status: ToolCallStatus::Failed,
            policy_decision: "POST_HOOK_DENY".to_string(),
            effective_args,
            output: format!("error: {reason}"),
            raw_result: Err(reason),
            duration_ms,
            stages_executed: stages,
        };
    }

    let audit_outcome = if cancelled_during_exec {
        "cancelled"
    } else if run_result.is_ok() {
        "ok"
    } else {
        "error"
    };
    audit_log::record_tool_with_duration(
        inv.workspace,
        inv.tool_name,
        &eval.decision,
        audit_outcome,
        run_result.as_ref().err().map(|s| s.as_str()),
        Some(duration_ms),
    );
    stages.push(LifecycleStage::OutputProcess);
    stages.push(LifecycleStage::Audit);
    stages.push(LifecycleStage::Complete);

    let extra_ctx = [pre.additional_context, post.additional_context]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join("\n");

    match run_result {
        Ok(raw_out) => {
            let processed = process_tool_output(
                inv.workspace,
                inv.call_id,
                raw_out,
                prefix_warning.as_deref(),
                &extra_ctx,
                inv.output_budget,
            );
            ToolLifecycleOutcome {
                call_id: inv.call_id.to_string(),
                tool_name: inv.tool_name.to_string(),
                class: inv.class,
                status: ToolCallStatus::Succeeded,
                policy_decision: eval.decision,
                effective_args,
                output: processed.clone(),
                raw_result: Ok(processed),
                duration_ms,
                stages_executed: stages,
            }
        }
        Err(err) => {
            let status = if cancelled_during_exec {
                ToolCallStatus::Cancelled
            } else {
                ToolCallStatus::Failed
            };
            let formatted = if cancelled_during_exec {
                "error: cancelled".to_string()
            } else {
                format!("error: {err}")
            };
            ToolLifecycleOutcome {
                call_id: inv.call_id.to_string(),
                tool_name: inv.tool_name.to_string(),
                class: inv.class,
                status,
                policy_decision: eval.decision,
                effective_args,
                output: formatted,
                raw_result: Err(err),
                duration_ms,
                stages_executed: stages,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn make_temp_ws(prefix: &str) -> std::path::PathBuf {
        let ws = std::env::temp_dir().join(format!(
            "champ-lifecycle-{prefix}-{}-{}",
            std::process::id(),
            crate::security::random_hex(4)
        ));
        let _ = std::fs::remove_dir_all(&ws);
        std::fs::create_dir_all(&ws).unwrap();
        ws
    }

    #[test]
    fn lifecycle_contract_covers_all_classes_and_explicit_exceptions() {
        assert_eq!(ALL_CONTRACTS.len(), ToolClass::ALL.len());
        for class in ToolClass::ALL {
            let contract = contract_for(class);
            assert_eq!(contract.class, class);
            for stage in LifecycleStage::ALL {
                let rule = contract.rule_for(stage);
                assert!(
                    rule.is_enforced(),
                    "stage {:?} must be enforced for {:?}",
                    stage,
                    class
                );
                if let Some((code, rationale)) = rule.exception_detail() {
                    assert!(!code.trim().is_empty());
                    assert!(!rationale.trim().is_empty());
                }
            }
        }
        // Ordinary has zero exceptions; specialized classes declare explicit reviewed exceptions.
        assert!(contract_for(ToolClass::Ordinary).exceptions().is_empty());
        assert!(!contract_for(ToolClass::ParallelRead)
            .exceptions()
            .is_empty());
        assert!(!contract_for(ToolClass::Lsp).exceptions().is_empty());
        assert!(!contract_for(ToolClass::McpPlugin).exceptions().is_empty());
        assert!(!contract_for(ToolClass::Subagent).exceptions().is_empty());
        assert!(!contract_for(ToolClass::Background).exceptions().is_empty());
    }

    #[test]
    fn classify_tool_maps_every_tool_class() {
        let cases = [
            (
                "read_file",
                json!({"path":"a.rs"}),
                false,
                false,
                false,
                ToolClass::Ordinary,
            ),
            (
                "read_file",
                json!({"path":"a.rs"}),
                false,
                false,
                true,
                ToolClass::ParallelRead,
            ),
            (
                "lsp_hover",
                json!({"path":"a.rs"}),
                false,
                false,
                false,
                ToolClass::Lsp,
            ),
            (
                "mcp_srv_echo",
                json!({}),
                true,
                false,
                false,
                ToolClass::McpPlugin,
            ),
            (
                "custom_plug",
                json!({}),
                false,
                true,
                false,
                ToolClass::McpPlugin,
            ),
            (
                "delegate_task",
                json!({"role":"r","task":"t"}),
                false,
                false,
                false,
                ToolClass::Subagent,
            ),
            (
                "run_terminal_cmd",
                json!({"command":"echo hi","background":true}),
                false,
                false,
                false,
                ToolClass::Background,
            ),
            (
                "read_terminal_job",
                json!({"jobId":"j1"}),
                false,
                false,
                false,
                ToolClass::Background,
            ),
            (
                "run_terminal_cmd",
                json!({"command":"echo hi","background":false}),
                false,
                false,
                false,
                ToolClass::Ordinary,
            ),
        ];
        for (name, args, is_mcp, is_plugin, is_par, expected) in cases {
            assert_eq!(
                classify_tool(name, &args, is_mcp, is_plugin, is_par),
                expected,
                "misclassified tool {name}"
            );
        }
    }

    #[tokio::test]
    #[allow(clippy::await_holding_lock)]
    async fn table_driven_lifecycle_enforces_auth_hooks_output_and_audit_across_all_classes() {
        let _env_guard = crate::security::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let prev_trust = std::env::var("CHAMP_TRUST_WORKSPACE").ok();
        std::env::set_var("CHAMP_TRUST_WORKSPACE", "1");

        let ws = make_temp_ws("table-all-classes");
        std::fs::create_dir_all(ws.join(".champ")).unwrap();
        // Install a PostToolUse hook that appends deterministic context for every tool class.
        #[cfg(not(windows))]
        {
            std::fs::write(
                ws.join(".champ/hooks.json"),
                json!({
                    "hooks": [{
                        "event": "PostToolUse",
                        "command": "sh",
                        "args": ["-c", "printf '{\"additionalContext\":\"post-hook-ok\"}'"]
                    }]
                })
                .to_string(),
            )
            .unwrap();
        }

        let cases = [
            (
                ToolClass::Ordinary,
                "read_file",
                json!({"path": "a.txt"}),
                false,
            ),
            (
                ToolClass::ParallelRead,
                "read_file",
                json!({"path": "a.txt"}),
                false,
            ),
            (
                ToolClass::Lsp,
                "lsp_hover",
                json!({"path": "a.rs", "line": 1, "character": 0}),
                false,
            ),
            (ToolClass::McpPlugin, "mcp_demo_tool", json!({}), true),
            (
                ToolClass::Subagent,
                "delegate_task",
                json!({"role": "r", "task": "t"}),
                true,
            ),
            (
                ToolClass::Background,
                "run_terminal_cmd",
                json!({"command": "echo ok", "background": true}),
                true,
            ),
        ];

        let tracker = PendingApprovalTracker::new();
        for (idx, (class, tool_name, args, requires_approval)) in cases.iter().enumerate() {
            let call_id = format!("call-{idx}");
            let big_payload = format!("class={} {}", class.as_str(), "x".repeat(600));
            let outcome = run_tool_lifecycle(
                ToolInvocation {
                    call_id: &call_id,
                    tool_name,
                    args,
                    class: *class,
                    workspace: &ws,
                    session_policy_rules: &[],
                    headless: true,
                    auto_approve: true,
                    requires_approval: *requires_approval,
                    output_budget: Some(300),
                    cancel: None,
                    pending_approvals: &tracker,
                    allowed_write_paths: None,
                },
                Ok(()),
                None,
                None,
                move |_eff_args| async move { Ok(big_payload) },
            )
            .await;

            assert_eq!(
                outcome.status,
                ToolCallStatus::Succeeded,
                "class {:?}",
                class
            );
            assert!(outcome.ok());
            assert_eq!(outcome.stages_executed.len(), LifecycleStage::ALL.len());
            assert!(
                outcome.output.contains("output truncated"),
                "output budgeting must run for {:?}",
                class
            );
            #[cfg(not(windows))]
            {
                // Verify spill file contains post-hook context.
                let spill_dir = ws.join(".champ/tool-outputs");
                let has_ctx = std::fs::read_dir(&spill_dir)
                    .unwrap()
                    .filter_map(|e| e.ok())
                    .filter(|e| e.file_name().to_string_lossy().starts_with(&call_id))
                    .any(|e| {
                        std::fs::read_to_string(e.path())
                            .map(|s| s.contains("post-hook-ok"))
                            .unwrap_or(false)
                    });
                assert!(has_ctx, "PostToolUse context must attach for {:?}", class);
            }
            assert!(
                tracker.is_empty(),
                "no leaked pending approval for {:?}",
                class
            );
        }

        let audit_entries = audit_log::tail_events(&ws, 20);
        assert_eq!(audit_entries.len(), cases.len());
        assert!(audit_entries.iter().all(|e| e.outcome == "ok"));

        if let Some(p) = prev_trust {
            std::env::set_var("CHAMP_TRUST_WORKSPACE", p);
        } else {
            std::env::remove_var("CHAMP_TRUST_WORKSPACE");
        }
        let _ = std::fs::remove_dir_all(&ws);
    }

    #[tokio::test]
    async fn serial_and_parallel_read_produce_matching_policy_and_audit_outcomes() {
        let ws_serial = make_temp_ws("eq-serial");
        let ws_parallel = make_temp_ws("eq-parallel");
        for ws in [&ws_serial, &ws_parallel] {
            std::fs::write(ws.join("hello.txt"), "hello world\n").unwrap();
            std::fs::create_dir_all(ws.join(".champ")).unwrap();
            std::fs::write(
                ws.join(".champ/policy.json"),
                json!({
                    "rules": [{
                        "kind": "path",
                        "target": "secret.txt",
                        "decision": "DENY",
                        "reason": "secret blocked"
                    }]
                })
                .to_string(),
            )
            .unwrap();
        }

        let tracker = PendingApprovalTracker::new();

        // 1. Allowed read_file
        let allow_args = json!({"path": "hello.txt"});
        let serial_ok = run_tool_lifecycle(
            ToolInvocation {
                call_id: "c-allow",
                tool_name: "read_file",
                args: &allow_args,
                class: ToolClass::Ordinary,
                workspace: &ws_serial,
                session_policy_rules: &[],
                headless: true,
                auto_approve: false,
                requires_approval: false,
                output_budget: Some(4000),
                cancel: None,
                pending_approvals: &tracker,
                    allowed_write_paths: None,
            },
            Ok(()),
            None,
            None,
            |_| async { Ok("hello world\n".to_string()) },
        )
        .await;
        let parallel_ok = run_tool_lifecycle(
            ToolInvocation {
                call_id: "c-allow",
                tool_name: "read_file",
                args: &allow_args,
                class: ToolClass::ParallelRead,
                workspace: &ws_parallel,
                session_policy_rules: &[],
                headless: true,
                auto_approve: false,
                requires_approval: false,
                output_budget: Some(4000),
                cancel: None,
                pending_approvals: &tracker,
                    allowed_write_paths: None,
            },
            Ok(()),
            None,
            None,
            |_| async { Ok("hello world\n".to_string()) },
        )
        .await;

        assert_eq!(serial_ok.status, parallel_ok.status);
        assert_eq!(serial_ok.policy_decision, parallel_ok.policy_decision);
        assert_eq!(serial_ok.output, parallel_ok.output);

        // 2. Denied read_file
        let deny_args = json!({"path": "secret.txt"});
        let serial_deny = run_tool_lifecycle(
            ToolInvocation {
                call_id: "c-deny",
                tool_name: "read_file",
                args: &deny_args,
                class: ToolClass::Ordinary,
                workspace: &ws_serial,
                session_policy_rules: &[],
                headless: true,
                auto_approve: false,
                requires_approval: false,
                output_budget: Some(4000),
                cancel: None,
                pending_approvals: &tracker,
                    allowed_write_paths: None,
            },
            Ok(()),
            None,
            None,
            |_| async { Ok("should not run".to_string()) },
        )
        .await;
        let parallel_deny = run_tool_lifecycle(
            ToolInvocation {
                call_id: "c-deny",
                tool_name: "read_file",
                args: &deny_args,
                class: ToolClass::ParallelRead,
                workspace: &ws_parallel,
                session_policy_rules: &[],
                headless: true,
                auto_approve: false,
                requires_approval: false,
                output_budget: Some(4000),
                cancel: None,
                pending_approvals: &tracker,
                    allowed_write_paths: None,
            },
            Ok(()),
            None,
            None,
            |_| async { Ok("should not run".to_string()) },
        )
        .await;

        assert_eq!(serial_deny.status, ToolCallStatus::Failed);
        assert_eq!(serial_deny.status, parallel_deny.status);
        assert_eq!(serial_deny.policy_decision, "DENY");
        assert_eq!(serial_deny.policy_decision, parallel_deny.policy_decision);
        assert_eq!(serial_deny.output, parallel_deny.output);

        let serial_audit = audit_log::tail_events(&ws_serial, 10);
        let parallel_audit = audit_log::tail_events(&ws_parallel, 10);
        assert_eq!(serial_audit.len(), parallel_audit.len());
        for (s, p) in serial_audit.iter().zip(parallel_audit.iter()) {
            assert_eq!(s.tool, p.tool);
            assert_eq!(s.policy, p.policy);
            assert_eq!(s.outcome, p.outcome);
            assert_eq!(s.detail, p.detail);
        }

        let _ = std::fs::remove_dir_all(&ws_serial);
        let _ = std::fs::remove_dir_all(&ws_parallel);
    }

    #[tokio::test]
    async fn denial_failure_and_cancellation_cleanup_pending_approval_and_audit() {
        let ws = make_temp_ws("cleanup-cases");
        let tracker = PendingApprovalTracker::new();
        let write_args = json!({"path": "out.txt", "content": "hi"});

        // Case 1: Approval denial — tracker sees pending ID during prompt, clears it after.
        let saw_pending = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let tracker_probe = tracker.clone();
        let saw_probe = Arc::clone(&saw_pending);
        let mut deny_cb = move |_req: &ApprovalRequest| {
            if tracker_probe.pending_ids().contains(&"c-deny".to_string()) {
                saw_probe.store(true, std::sync::atomic::Ordering::SeqCst);
            }
            false
        };
        let denied = run_tool_lifecycle(
            ToolInvocation {
                call_id: "c-deny",
                tool_name: "write_file",
                args: &write_args,
                class: ToolClass::Ordinary,
                workspace: &ws,
                session_policy_rules: &[],
                headless: false,
                auto_approve: false,
                requires_approval: true,
                output_budget: Some(4000),
                cancel: None,
                pending_approvals: &tracker,
                    allowed_write_paths: None,
            },
            Ok(()),
            Some(&mut deny_cb),
            None,
            |_| async { Ok("unreachable".to_string()) },
        )
        .await;
        assert!(saw_pending.load(std::sync::atomic::Ordering::SeqCst));
        assert_eq!(denied.status, ToolCallStatus::Failed);
        assert!(denied.status.is_terminal());
        assert_eq!(denied.policy_decision, "ASK");
        assert!(tracker.is_empty(), "pending approval leaked after denial");

        // Case 2: Cancellation during approval prompt clears pending approval & audits cancelled.
        let cancel_prompt = CancelHandle::new();
        let cancel_trigger = cancel_prompt.clone();
        let mut cancel_cb = move |_req: &ApprovalRequest| {
            cancel_trigger.cancel();
            false
        };
        let cancelled_approval = run_tool_lifecycle(
            ToolInvocation {
                call_id: "c-cancel-ask",
                tool_name: "write_file",
                args: &write_args,
                class: ToolClass::Ordinary,
                workspace: &ws,
                session_policy_rules: &[],
                headless: false,
                auto_approve: false,
                requires_approval: true,
                output_budget: Some(4000),
                cancel: Some(cancel_prompt),
                pending_approvals: &tracker,
                    allowed_write_paths: None,
            },
            Ok(()),
            Some(&mut cancel_cb),
            None,
            |_| async { Ok("unreachable".to_string()) },
        )
        .await;
        assert_eq!(cancelled_approval.status, ToolCallStatus::Cancelled);
        assert!(cancelled_approval.status.is_terminal());
        assert!(tracker.is_empty(), "pending approval leaked after cancel");

        // Case 3: Execution failure produces terminal Failed outcome + error audit.
        let failed = run_tool_lifecycle(
            ToolInvocation {
                call_id: "c-fail",
                tool_name: "write_file",
                args: &write_args,
                class: ToolClass::Ordinary,
                workspace: &ws,
                session_policy_rules: &[],
                headless: true,
                auto_approve: true,
                requires_approval: true,
                output_budget: Some(4000),
                cancel: None,
                pending_approvals: &tracker,
                    allowed_write_paths: None,
            },
            Ok(()),
            None,
            None,
            |_| async { Err("disk full".to_string()) },
        )
        .await;
        assert_eq!(failed.status, ToolCallStatus::Failed);
        assert!(failed.output.contains("disk full"));
        assert!(tracker.is_empty());

        // Case 4: Pre-execution cancellation produces terminal Cancelled outcome + cancelled audit.
        let pre_cancel = CancelHandle::new();
        pre_cancel.cancel();
        let cancelled_pre = run_tool_lifecycle(
            ToolInvocation {
                call_id: "c-cancel-pre",
                tool_name: "read_file",
                args: &json!({"path": "a.txt"}),
                class: ToolClass::ParallelRead,
                workspace: &ws,
                session_policy_rules: &[],
                headless: true,
                auto_approve: true,
                requires_approval: false,
                output_budget: Some(4000),
                cancel: Some(pre_cancel),
                pending_approvals: &tracker,
                    allowed_write_paths: None,
            },
            Ok(()),
            None,
            None,
            |_| async { Ok("unreachable".to_string()) },
        )
        .await;
        assert_eq!(cancelled_pre.status, ToolCallStatus::Cancelled);
        assert!(tracker.is_empty());

        // Verify all 4 terminal outcomes landed in chronological order in the hash-chained audit log.
        let events = audit_log::tail_events(&ws, 10);
        assert_eq!(events.len(), 4);
        assert_eq!(events[0].outcome, "denied"); // c-deny
        assert_eq!(events[1].outcome, "cancelled"); // c-cancel-ask
        assert_eq!(events[2].outcome, "error"); // c-fail
        assert_eq!(events[3].outcome, "cancelled"); // c-cancel-pre
        assert_eq!(audit_log::verify_hash_chain(&ws), Ok(4));

        let _ = std::fs::remove_dir_all(&ws);
    }
}
