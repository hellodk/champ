//! Native subagents (`delegate_task`) and multi-agent team runner (`champ team run`).

#[cfg(test)]
use std::fs;
use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::budget::{BudgetUsage, RunBudget, StopReason};
use super::llm::{self, LlmEndpoint};
use super::runtime_lifecycle::{RuntimeLifecycle, TerminalStatus};
use super::{AgentRuntimeContext, TurnHooks};
use crate::cancel::CancelHandle;

pub const MAX_SUBAGENT_DEPTH: u8 = 3;

static SUBAGENT_RUN_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn next_subagent_run_id() -> String {
    let seq = SUBAGENT_RUN_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
    format!("sub-{}-{seq}", std::process::id())
}

/// Lifecycle state of a delegated child run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubagentRunState {
    Pending,
    Running,
    Completed,
    Partial,
    Cancelled,
    TimedOut,
    BudgetExhausted,
    PolicyDenied,
    Failed,
}

impl SubagentRunState {
    pub fn is_terminal(self) -> bool {
        !matches!(self, Self::Pending | Self::Running)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Running => "running",
            Self::Completed => "completed",
            Self::Partial => "partial",
            Self::Cancelled => "cancelled",
            Self::TimedOut => "timeout",
            Self::BudgetExhausted => "budget_exhausted",
            Self::PolicyDenied => "policy_denied",
            Self::Failed => "failed",
        }
    }

    pub fn from_stop_reason(reason: &StopReason, has_partial_output: bool) -> Self {
        match reason {
            StopReason::Completed => Self::Completed,
            StopReason::UserCancelled => {
                if has_partial_output {
                    Self::Partial
                } else {
                    Self::Cancelled
                }
            }
            StopReason::Timeout { .. } => {
                if has_partial_output {
                    Self::Partial
                } else {
                    Self::TimedOut
                }
            }
            StopReason::BudgetExhausted { .. } => {
                if has_partial_output {
                    Self::Partial
                } else {
                    Self::BudgetExhausted
                }
            }
            StopReason::PolicyDenied { .. } => Self::PolicyDenied,
            StopReason::ProviderFailure { .. } | StopReason::Failed { .. } => Self::Failed,
        }
    }
}

/// Enforces legal transitions for [`SubagentRunState`]; terminal states are immutable.
pub fn is_legal_subagent_transition(from: SubagentRunState, to: SubagentRunState) -> bool {
    if from.is_terminal() {
        return false;
    }
    matches!(
        (from, to),
        (
            SubagentRunState::Pending,
            SubagentRunState::Running
                | SubagentRunState::Cancelled
                | SubagentRunState::PolicyDenied
                | SubagentRunState::TimedOut
                | SubagentRunState::BudgetExhausted
                | SubagentRunState::Failed
        ) | (
            SubagentRunState::Running,
            SubagentRunState::Completed
                | SubagentRunState::Partial
                | SubagentRunState::Cancelled
                | SubagentRunState::TimedOut
                | SubagentRunState::BudgetExhausted
                | SubagentRunState::PolicyDenied
                | SubagentRunState::Failed
        )
    )
}

/// Correlation metadata preserved across nested parent → child delegation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubagentCorrelation {
    pub run_id: String,
    pub parent_run_id: Option<String>,
    pub parent_tool_call_id: Option<String>,
    pub root_task_id: Option<String>,
    pub depth: u8,
}

impl SubagentCorrelation {
    pub fn child_of(
        parent: Option<&SubagentCorrelation>,
        parent_tool_call_id: Option<String>,
        depth: u8,
    ) -> Self {
        Self {
            run_id: next_subagent_run_id(),
            parent_run_id: parent.map(|p| p.run_id.clone()),
            parent_tool_call_id,
            root_task_id: parent.and_then(|p| p.root_task_id.clone()),
            depth,
        }
    }
}

/// Categorized error kinds for delegated child runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubagentErrorKind {
    DepthExceeded,
    PolicyDenied,
    InvalidModel,
    Timeout,
    BudgetExhausted,
    ProviderFailure,
    ToolFailure,
    LifecycleError,
    Cancelled,
    Unknown,
}

/// Structured error envelope attached whenever a child run does not succeed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubagentErrorEnvelope {
    pub kind: SubagentErrorKind,
    pub message: String,
    pub retryable: bool,
}

/// Retry policy for idempotent read-only operations inside delegated runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubagentRetryPolicy {
    pub max_retries: u8,
    pub backoff_ms: u64,
}

impl Default for SubagentRetryPolicy {
    fn default() -> Self {
        Self {
            max_retries: 1,
            backoff_ms: 250,
        }
    }
}

/// Returns true only for idempotent read-only tools that are safe to retry.
/// Mutating, shell, delegation, and unknown/external tools return false.
pub fn is_retryable_operation(tool_name: &str) -> bool {
    matches!(
        tool_name,
        "read_file"
            | "list_files"
            | "grep_search"
            | "search_files"
            | "code_search"
            | "git_status"
            | "git_diff"
            | "git_log"
            | "lsp_hover"
            | "lsp_diagnostics"
            | "lsp_definition"
            | "lsp_references"
    )
}

/// Compute the earlier of a parent deadline and an optional child max duration.
pub fn effective_deadline(
    parent_deadline: Option<Instant>,
    child_max_duration: Option<Duration>,
) -> Option<Instant> {
    let child_deadline = child_max_duration.map(|d| Instant::now() + d);
    match (parent_deadline, child_deadline) {
        (Some(p), Some(c)) => Some(p.min(c)),
        (Some(p), None) => Some(p),
        (None, Some(c)) => Some(c),
        (None, None) => None,
    }
}

#[derive(Debug, Clone)]
pub struct SubagentRequest {
    pub role: String,
    pub task: String,
    pub read_only: bool,
    pub permission_profile: crate::policy_cmd::PermissionProfile,
    pub max_iterations: u32,
    pub model: Option<String>,
    pub depth: u8,
    pub session_policy_rules: Vec<crate::policy_cmd::PolicyRule>,
    pub allowed_tools: Option<Vec<String>>,
    pub allowed_write_paths: Option<Vec<String>>,
    pub ssh_target: Option<crate::remote_ssh::SshTarget>,
    pub budget: Option<RunBudget>,
    pub correlation: Option<SubagentCorrelation>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SubagentOutcome {
    pub role: String,
    pub model: String,
    pub status: String,
    pub output: String,
    pub state: SubagentRunState,
    pub stop_reason: StopReason,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub correlation: Option<SubagentCorrelation>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub partial_output: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<SubagentErrorEnvelope>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub usage: Option<BudgetUsage>,
}

impl SubagentOutcome {
    pub fn is_failure(&self) -> bool {
        self.error.is_some()
            || matches!(
                self.state,
                SubagentRunState::Failed
                    | SubagentRunState::PolicyDenied
                    | SubagentRunState::TimedOut
                    | SubagentRunState::BudgetExhausted
                    | SubagentRunState::Cancelled
            )
    }

    /// Format a clear, unambiguous summary for the parent agent that never
    /// confuses a failure or partial result with an empty successful result.
    pub fn format_for_parent(&self) -> String {
        let header = format!(
            "[Subagent {} | model={} | state={} | stop_reason={}]",
            self.role,
            self.model,
            self.state.as_str(),
            self.stop_reason.as_status_str()
        );
        if let Some(ref err) = self.error {
            let mut body = format!("{header}\nError ({:?}): {}", err.kind, err.message);
            if let Some(ref partial) = self.partial_output {
                body.push_str(&format!("\n\nPartial output:\n{partial}"));
            }
            return body;
        }
        if let Some(ref partial) = self.partial_output {
            return format!("{header}\nPartial output (incomplete):\n{partial}");
        }
        format!("{header}\n{}", self.output)
    }
}

#[cfg(test)]
#[derive(Debug, Clone, Deserialize)]
pub struct TeamMemberDef {
    pub role: String,
    #[serde(default, alias = "systemPrompt")]
    pub prompt: String,
    #[serde(default, alias = "readOnly")]
    pub read_only: bool,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub max_iterations: Option<u32>,
}

#[cfg(test)]
#[derive(Debug, Clone, Deserialize)]
pub struct TeamDef {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub mode: Option<String>,
    #[serde(default, alias = "agents")]
    pub members: Vec<TeamMemberDef>,
}

pub fn run_subagent<'a>(
    workspace: &'a Path,
    parent_ep: &'a LlmEndpoint,
    req: SubagentRequest,
    parent_read_only: bool,
    auto_approve: bool,
    abort: Option<Arc<AtomicBool>>,
) -> Pin<Box<dyn Future<Output = Result<SubagentOutcome, String>> + Send + 'a>> {
    let parent_cancel = abort.map(|flag| CancelHandle::from_legacy(Some(flag)));
    run_subagent_with_cancel(
        workspace,
        parent_ep,
        req,
        parent_read_only,
        auto_approve,
        parent_cancel,
    )
}

/// Run an isolated subagent with structured parent→child [`CancelHandle`] propagation
/// and [`RuntimeLifecycle`] ownership.
///
/// Subagents intentionally isolate `session_id`, conversation messages, pending edits,
/// plan items, background job ownership, and pending approval slots from the parent.
pub fn run_subagent_with_cancel<'a>(
    workspace: &'a Path,
    parent_ep: &'a LlmEndpoint,
    req: SubagentRequest,
    parent_read_only: bool,
    auto_approve: bool,
    parent_cancel: Option<CancelHandle>,
) -> Pin<Box<dyn Future<Output = Result<SubagentOutcome, String>> + Send + 'a>> {
    let lifecycle = RuntimeLifecycle::for_subagent(parent_cancel);
    run_subagent_with_lifecycle(
        workspace,
        parent_ep,
        req,
        parent_read_only,
        auto_approve,
        lifecycle,
    )
}

pub fn run_subagent_with_lifecycle<'a>(
    workspace: &'a Path,
    parent_ep: &'a LlmEndpoint,
    req: SubagentRequest,
    parent_read_only: bool,
    auto_approve: bool,
    lifecycle: Arc<RuntimeLifecycle>,
) -> Pin<Box<dyn Future<Output = Result<SubagentOutcome, String>> + Send + 'a>> {
    run_subagent_with_activity(
        workspace,
        parent_ep,
        req,
        parent_read_only,
        auto_approve,
        lifecycle,
        None,
    )
}

pub fn run_subagent_with_activity<'a>(
    workspace: &'a Path,
    parent_ep: &'a LlmEndpoint,
    req: SubagentRequest,
    parent_read_only: bool,
    auto_approve: bool,
    lifecycle: Arc<RuntimeLifecycle>,
    on_activity: Option<Box<dyn FnMut(String) + Send + 'static>>,
) -> Pin<Box<dyn Future<Output = Result<SubagentOutcome, String>> + Send + 'a>> {
    Box::pin(async move {
        if req.depth >= MAX_SUBAGENT_DEPTH {
            lifecycle.close();
            return Err(format!(
                "max subagent depth ({MAX_SUBAGENT_DEPTH}) reached for role {}",
                req.role
            ));
        }
        let layers = match crate::policy_cmd::load_policy_layers_struct(workspace, None) {
            Ok(l) => l.with_session_rules(&req.session_policy_rules),
            Err(e) => {
                lifecycle.close();
                let reason = format!("subagent policy load failed (fail-closed): {e}");
                crate::audit_log::record_tool(
                    workspace,
                    "subagent",
                    "DENY",
                    "denied",
                    Some(&reason),
                );
                return Err(reason);
            }
        };
        let policy = crate::policy_cmd::evaluate_one(&layers, "subagent", &req.role, false, true);
        if policy.decision != "ALLOW" {
            lifecycle.close();
            let reason = if policy.reason.is_empty() {
                format!("subagent '{}' denied by policy", req.role)
            } else {
                policy.reason
            };
            crate::audit_log::record_tool(
                workspace,
                "subagent",
                &policy.decision,
                "denied",
                Some(&reason),
            );
            return Err(reason);
        }

        let ep = match req.model.as_deref() {
            Some(m) => match llm::switch_endpoint_model(parent_ep, m) {
                Ok(switched) => switched,
                Err(e) => {
                    lifecycle.close();
                    return Err(e);
                }
            },
            None => parent_ep.clone(),
        };

        let correlation = req
            .correlation
            .unwrap_or_else(|| SubagentCorrelation::child_of(None, None, req.depth + 1));

        if lifecycle.is_cancelled() || lifecycle.is_closed() {
            lifecycle.close();
            return Ok(SubagentOutcome {
                role: req.role,
                model: ep.model,
                status: TerminalStatus::Cancelled.as_str().to_string(),
                output: String::new(),
                state: SubagentRunState::Cancelled,
                stop_reason: StopReason::UserCancelled,
                correlation: Some(correlation),
                partial_output: None,
                error: Some(SubagentErrorEnvelope {
                    kind: SubagentErrorKind::Cancelled,
                    message: "subagent cancelled before execution started".into(),
                    retryable: false,
                }),
                usage: None,
            });
        }

        let turn = match lifecycle.begin_turn() {
            Ok(guard) => guard,
            Err(e) => {
                lifecycle.close();
                return Err(format!("subagent lifecycle error: {e}"));
            }
        };

        let child_read_only =
            parent_read_only || req.read_only || req.permission_profile.read_only();
        let child_auto_approve = auto_approve && req.permission_profile.auto_approve();
        let system_prompt = format!(
            "You are a focused Champ subagent acting as '{}'. Complete the delegated task thoroughly using your tools and return a concise, factual summary of findings and changes.",
            req.role
        );
        let mut ctx =
            AgentRuntimeContext::new(workspace, ep.clone(), child_read_only, child_auto_approve)
                .await
                .with_subagent_depth(req.depth + 1)
                .with_system_prompt(system_prompt);
        // The resolved profile is a floor: a child cannot elevate a supervised/read-only parent.
        ctx.permission_profile = if child_read_only {
            crate::policy_cmd::PermissionProfile::ReadOnly
        } else if child_auto_approve {
            crate::policy_cmd::PermissionProfile::Autonomous
        } else {
            crate::policy_cmd::PermissionProfile::Supervised
        };
        // Subagents intentionally isolate session_id from the parent.
        ctx.session_id = None;
        ctx.session_policy_rules = req.session_policy_rules;
        ctx.allowed_tools = req.allowed_tools;
        ctx.allowed_write_paths = req.allowed_write_paths;
        ctx.ssh_target = req.ssh_target;
        ctx.run_budget = req.budget.clone();
        let deadline = effective_deadline(
            None,
            req.budget
                .as_ref()
                .and_then(|b| b.max_elapsed_secs)
                .map(Duration::from_secs),
        );
        let retry_policy = SubagentRetryPolicy::default();
        let max_attempts = if child_read_only {
            1 + u32::from(retry_policy.max_retries)
        } else {
            1
        };
        let mut hooks = TurnHooks {
            abort: Some(turn.abort_flag()),
            cancel: Some(turn.cancel_handle()),
            on_tool_start: on_activity.map(|mut callback| {
                Box::new(move |_id: &str, name: &str, _args: &serde_json::Value| {
                    callback(format!("Running {name}"));
                }) as Box<dyn FnMut(&str, &str, &serde_json::Value) + Send>
            }),
            ..TurnHooks::default()
        };
        let mut jsonl = None;
        let mut attempt = 0u32;
        let res = loop {
            attempt += 1;
            let run_fut = super::run_loop_with_ctx(
                &mut ctx,
                &req.task,
                None,
                req.max_iterations.clamp(1, 25),
                true,
                &mut hooks,
                &mut jsonl,
                None,
            );
            let outcome = if let Some(dl) = deadline {
                let remaining = dl.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    Err("subagent deadline exceeded".to_string())
                } else {
                    match tokio::time::timeout(remaining, run_fut).await {
                        Ok(r) => r,
                        Err(_) => {
                            turn.abort_flag()
                                .store(true, std::sync::atomic::Ordering::SeqCst);
                            Err("subagent deadline exceeded".to_string())
                        }
                    }
                }
            } else {
                run_fut.await
            };
            let should_retry = match &outcome {
                Err(msg) if attempt < max_attempts && !turn.is_cancelled() => {
                    let lower = msg.to_ascii_lowercase();
                    lower.contains("http 429")
                        || lower.contains("http 503")
                        || lower.contains("connection reset")
                        || lower.contains("overloaded")
                }
                _ => false,
            };
            if should_retry {
                tokio::time::sleep(Duration::from_millis(retry_policy.backoff_ms)).await;
                continue;
            }
            break outcome;
        };
        let usage = ctx.last_budget_usage.clone();
        let stop_from_ctx = ctx.last_stop_reason.clone();
        ctx.shutdown().await;

        let out = match res {
            Ok((output, status)) => {
                let cancelled = turn.is_cancelled();
                let stop_reason = stop_from_ctx
                    .unwrap_or_else(|| StopReason::from_loop_status(status, cancelled, None));
                let has_partial = !output.trim().is_empty() && !stop_reason.is_success();
                let state = SubagentRunState::from_stop_reason(&stop_reason, has_partial);
                let terminal = match state {
                    SubagentRunState::Completed => TerminalStatus::Completed,
                    SubagentRunState::Cancelled => TerminalStatus::Cancelled,
                    SubagentRunState::Partial => {
                        TerminalStatus::from_loop_status(status, cancelled)
                    }
                    SubagentRunState::TimedOut
                    | SubagentRunState::BudgetExhausted
                    | SubagentRunState::PolicyDenied
                    | SubagentRunState::Failed => TerminalStatus::Failed,
                    SubagentRunState::Pending | SubagentRunState::Running => {
                        TerminalStatus::from_loop_status(status, cancelled)
                    }
                };
                let effective = turn.finish(terminal);
                let error = if stop_reason.is_success() {
                    None
                } else {
                    let kind = match &stop_reason {
                        StopReason::UserCancelled => SubagentErrorKind::Cancelled,
                        StopReason::PolicyDenied { .. } => SubagentErrorKind::PolicyDenied,
                        StopReason::Timeout { .. } => SubagentErrorKind::Timeout,
                        StopReason::BudgetExhausted { .. } => SubagentErrorKind::BudgetExhausted,
                        StopReason::ProviderFailure { .. } => SubagentErrorKind::ProviderFailure,
                        StopReason::Failed { .. } => SubagentErrorKind::Unknown,
                        StopReason::Completed => SubagentErrorKind::Unknown,
                    };
                    Some(SubagentErrorEnvelope {
                        kind,
                        message: stop_reason.display_label(),
                        retryable: false,
                    })
                };
                let partial_output = if has_partial {
                    Some(output.clone())
                } else {
                    None
                };
                crate::audit_log::record_tool(
                    workspace,
                    "subagent",
                    &policy.decision,
                    if stop_reason.is_success() {
                        "ok"
                    } else {
                        "stopped"
                    },
                    Some(&req.role),
                );
                Ok(SubagentOutcome {
                    role: req.role,
                    model: ep.model,
                    status: if stop_reason.is_success() {
                        effective.as_str().to_string()
                    } else {
                        stop_reason.as_status_str().to_string()
                    },
                    output,
                    state,
                    stop_reason,
                    correlation: Some(correlation),
                    partial_output,
                    error,
                    usage,
                })
            }
            Err(e) => {
                let terminal = if turn.is_cancelled() {
                    TerminalStatus::Cancelled
                } else {
                    TerminalStatus::Failed
                };
                let _ = turn.finish(terminal);
                crate::audit_log::record_tool(
                    workspace,
                    "subagent",
                    &policy.decision,
                    "error",
                    Some(&e),
                );
                Err(e)
            }
        };
        lifecycle.close();
        out
    })
}

#[cfg(test)]
pub fn load_team_def(workspace: &Path, team_name: &str) -> Result<TeamDef, String> {
    if !crate::session::is_valid_session_id(team_name) {
        return Err(format!("invalid team name: {team_name}"));
    }
    let dir = workspace.join(".champ").join("teams");
    for ext in ["yaml", "yml", "json"] {
        let p = dir.join(format!("{team_name}.{ext}"));
        if !p.is_file() {
            continue;
        }
        let raw = fs::read_to_string(&p).map_err(|e| e.to_string())?;
        let mut def: TeamDef = if ext == "json" {
            serde_json::from_str(&raw).map_err(|e| format!("{}: {e}", p.display()))?
        } else {
            serde_yaml::from_str(&raw).map_err(|e| format!("{}: {e}", p.display()))?
        };
        if def.name.is_empty() {
            def.name = team_name.to_string();
        }
        return Ok(def);
    }
    Err(format!(
        "team '{team_name}' not found under .champ/teams/*.yaml|json"
    ))
}

pub fn subagent_tool_spec() -> Value {
    json!({
        "type": "function",
        "function": {
            "name": "delegate_task",
            "description": "Spawn an isolated Champ subagent for a focused subtask and return its summary.",
            "parameters": {
                "type": "object",
                "properties": {
                    "role": { "type": "string", "description": "Short role name (e.g. 'Researcher', 'Reviewer')" },
                    "task": { "type": "string", "description": "Clear subtask prompt and expected output" },
                    "readOnly": { "type": "boolean", "description": "Restrict subagent to read-only tools (default false)" },
                    "model": { "type": "string", "description": "Optional provider/model or model id override" },
                    "maxIterations": { "type": "integer", "description": "Optional max tool iterations (default 15)" }
                },
                "required": ["role", "task"]
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loads_yaml_team_definition() {
        let ws = std::env::temp_dir().join(format!("champ-team-{}", std::process::id()));
        let _ = fs::remove_dir_all(&ws);
        fs::create_dir_all(ws.join(".champ/teams")).unwrap();
        fs::write(
            ws.join(".champ/teams/review.yaml"),
            "mode: parallel\nmembers:\n  - role: Security\n    readOnly: true\n  - role: Tests\n    readOnly: true\n",
        )
        .unwrap();
        let def = load_team_def(&ws, "review").unwrap();
        assert_eq!(def.mode.as_deref(), Some("parallel"));
        assert_eq!(def.members.len(), 2);
        assert!(def.members[0].read_only);
        let _ = fs::remove_dir_all(&ws);
    }

    #[tokio::test]
    #[allow(clippy::await_holding_lock)]
    async fn run_subagent_fails_closed_when_user_policy_is_corrupt() {
        let _guard = crate::security::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let ws = std::env::temp_dir().join(format!("champ-sub-failclosed-{}", std::process::id()));
        let _ = fs::remove_dir_all(&ws);
        let home = ws.join(".home");
        fs::create_dir_all(home.join(".champ")).unwrap();
        fs::write(home.join(".champ/policy.json"), "{invalid json").unwrap();
        let prev_home = std::env::var("CHAMP_HOME").ok();
        std::env::set_var("CHAMP_HOME", &home);

        let ep = LlmEndpoint {
            id: "mock".into(),
            name: "Mock".into(),
            kind: super::llm::ProviderKind::Ollama,
            base_url: "http://127.0.0.1:9".into(),
            model: "llama3.2".into(),
            api_key: None,
            capabilities: super::llm::detect_capabilities(
                super::llm::ProviderKind::Ollama,
                "llama3.2",
                None,
            ),
        };
        let err = run_subagent(
            &ws,
            &ep,
            SubagentRequest {
                role: "Reviewer".into(),
                task: "check".into(),
                read_only: true,
                permission_profile: crate::policy_cmd::PermissionProfile::ReadOnly,
                max_iterations: 2,
                model: None,
                depth: 0,
                session_policy_rules: Vec::new(),
                allowed_tools: None,
                allowed_write_paths: None,
                ssh_target: None,
                budget: None,
                correlation: None,
            },
            false,
            true,
            None,
        )
        .await
        .unwrap_err();
        assert!(err.contains("fail-closed"));

        if let Some(v) = prev_home {
            std::env::set_var("CHAMP_HOME", v);
        } else {
            std::env::remove_var("CHAMP_HOME");
        }
        let _ = fs::remove_dir_all(&ws);
    }

    #[tokio::test]
    #[allow(clippy::await_holding_lock)]
    async fn subagent_inherits_parent_cancellation_and_isolates_session_and_shutdown() {
        let _guard = crate::security::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let ws = std::env::temp_dir().join(format!("champ-sub-cancel-{}", std::process::id()));
        let _ = fs::remove_dir_all(&ws);
        let home = ws.join(".home");
        fs::create_dir_all(home.join(".champ")).unwrap();
        let prev_home = std::env::var("CHAMP_HOME").ok();
        std::env::set_var("CHAMP_HOME", &home);

        let ep = LlmEndpoint {
            id: "mock".into(),
            name: "Mock".into(),
            kind: super::llm::ProviderKind::Ollama,
            base_url: "http://127.0.0.1:9".into(),
            model: "llama3.2".into(),
            api_key: None,
            capabilities: super::llm::detect_capabilities(
                super::llm::ProviderKind::Ollama,
                "llama3.2",
                None,
            ),
        };

        let parent = RuntimeLifecycle::new(
            crate::agent::runtime_lifecycle::InterfaceKind::Rpc,
            Some("parent-session-123".into()),
        );
        let parent_turn = parent.begin_turn().unwrap();
        let child = parent.spawn_child(
            crate::agent::runtime_lifecycle::InterfaceKind::Subagent,
            Some("should-be-ignored".into()),
        );
        assert_eq!(child.session_id(), None, "subagent must isolate session_id");

        // Cancel parent before child executes -> child resolves immediately as cancelled and closes
        assert!(parent.cancel());
        assert!(child.is_cancelled());

        let outcome = run_subagent_with_lifecycle(
            &ws,
            &ep,
            SubagentRequest {
                role: "Reviewer".into(),
                task: "inspect".into(),
                read_only: true,
                permission_profile: crate::policy_cmd::PermissionProfile::ReadOnly,
                max_iterations: 2,
                model: None,
                depth: 0,
                session_policy_rules: Vec::new(),
                allowed_tools: None,
                allowed_write_paths: None,
                ssh_target: None,
                budget: None,
                correlation: None,
            },
            false,
            true,
            Arc::clone(&child),
        )
        .await
        .expect("pre-cancelled subagent returns cancelled outcome");
        assert_eq!(outcome.status, "cancelled");
        assert_eq!(outcome.state, SubagentRunState::Cancelled);
        assert!(outcome.is_failure());
        assert!(outcome.error.is_some());
        assert!(child.is_closed(), "child lifecycle must close on shutdown");
        assert!(!child.is_busy(), "child must not leave stale busy state");
        assert_eq!(child.last_terminal_status(), Some(TerminalStatus::Closed));
        assert_eq!(
            parent_turn.finish(TerminalStatus::Completed),
            TerminalStatus::Cancelled
        );

        // Cancelling a child does NOT cancel the parent or prevent parent reuse
        let parent_turn_2 = parent.begin_turn().unwrap();
        let child_2 = parent.spawn_child(
            crate::agent::runtime_lifecycle::InterfaceKind::Subagent,
            None,
        );
        child_2.cancel();
        assert!(child_2.is_cancelled());
        assert!(!parent.is_cancelled());
        assert_eq!(
            parent_turn_2.finish(TerminalStatus::Completed),
            TerminalStatus::Completed
        );

        if let Some(v) = prev_home {
            std::env::set_var("CHAMP_HOME", v);
        } else {
            std::env::remove_var("CHAMP_HOME");
        }
        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn legal_subagent_state_transitions_enforce_terminal_immutability() {
        assert!(is_legal_subagent_transition(
            SubagentRunState::Pending,
            SubagentRunState::Running
        ));
        assert!(is_legal_subagent_transition(
            SubagentRunState::Pending,
            SubagentRunState::Cancelled
        ));
        assert!(is_legal_subagent_transition(
            SubagentRunState::Running,
            SubagentRunState::Completed
        ));
        assert!(is_legal_subagent_transition(
            SubagentRunState::Running,
            SubagentRunState::Partial
        ));
        assert!(!is_legal_subagent_transition(
            SubagentRunState::Completed,
            SubagentRunState::Running
        ));
        assert!(!is_legal_subagent_transition(
            SubagentRunState::Failed,
            SubagentRunState::Completed
        ));
        assert!(!is_legal_subagent_transition(
            SubagentRunState::BudgetExhausted,
            SubagentRunState::Running
        ));
    }

    #[test]
    fn retry_rules_allow_only_idempotent_read_only_tools() {
        assert!(is_retryable_operation("read_file"));
        assert!(is_retryable_operation("grep_search"));
        assert!(is_retryable_operation("lsp_diagnostics"));

        assert!(!is_retryable_operation("write_file"));
        assert!(!is_retryable_operation("edit_file"));
        assert!(!is_retryable_operation("run_command"));
        assert!(!is_retryable_operation("delegate_task"));
        assert!(!is_retryable_operation("unknown_mcp_tool"));
    }

    #[test]
    fn correlation_and_deadline_propagate_across_nesting() {
        let root = SubagentCorrelation {
            run_id: "root-1".into(),
            parent_run_id: None,
            parent_tool_call_id: None,
            root_task_id: Some("task-42".into()),
            depth: 0,
        };
        let child = SubagentCorrelation::child_of(Some(&root), Some("call-1".into()), 1);
        assert_eq!(child.parent_run_id.as_deref(), Some("root-1"));
        assert_eq!(child.parent_tool_call_id.as_deref(), Some("call-1"));
        assert_eq!(child.root_task_id.as_deref(), Some("task-42"));
        assert_eq!(child.depth, 1);

        let now = Instant::now();
        let parent_deadline = now + Duration::from_secs(10);
        let eff = effective_deadline(Some(parent_deadline), Some(Duration::from_secs(60)))
            .expect("deadline");
        assert_eq!(
            eff, parent_deadline,
            "child must not extend parent deadline"
        );
    }

    #[test]
    fn outcome_distinguishes_failure_from_empty_success_and_surfaces_partial() {
        let empty_ok = SubagentOutcome {
            role: "Reviewer".into(),
            model: "mock".into(),
            status: "completed".into(),
            output: String::new(),
            state: SubagentRunState::Completed,
            stop_reason: StopReason::Completed,
            correlation: None,
            partial_output: None,
            error: None,
            usage: None,
        };
        assert!(!empty_ok.is_failure());
        assert!(empty_ok.format_for_parent().contains("state=completed"));

        let partial_fail = SubagentOutcome {
            role: "Reviewer".into(),
            model: "mock".into(),
            status: "budget_exhausted".into(),
            output: "partial findings".into(),
            state: SubagentRunState::Partial,
            stop_reason: StopReason::BudgetExhausted {
                limit_kind: super::super::budget::BudgetLimitKind::Turns,
                used: 3,
                limit: 3,
            },
            correlation: None,
            partial_output: Some("partial findings".into()),
            error: Some(SubagentErrorEnvelope {
                kind: SubagentErrorKind::BudgetExhausted,
                message: "budget exhausted".into(),
                retryable: false,
            }),
            usage: None,
        };
        assert!(partial_fail.is_failure());
        let formatted = partial_fail.format_for_parent();
        assert!(formatted.contains("Error (BudgetExhausted)"));
        assert!(formatted.contains("partial findings"));
    }
}
