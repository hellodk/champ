//! Native subagents (`delegate_task`) and multi-agent team runner (`champ team run`).

#[cfg(test)]
use std::fs;
use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

#[cfg(test)]
use serde::Deserialize;
use serde::Serialize;
use serde_json::{json, Value};

use super::llm::{self, LlmEndpoint};
use super::runtime_lifecycle::{RuntimeLifecycle, TerminalStatus};
use super::{AgentRuntimeContext, TurnHooks};
use crate::cancel::CancelHandle;

pub const MAX_SUBAGENT_DEPTH: u8 = 3;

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
}

#[derive(Debug, Clone, Serialize)]
pub struct SubagentOutcome {
    pub role: String,
    pub model: String,
    pub status: String,
    pub output: String,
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
    run_subagent_with_activity(workspace, parent_ep, req, parent_read_only, auto_approve, lifecycle, None)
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

        if lifecycle.is_cancelled() || lifecycle.is_closed() {
            lifecycle.close();
            return Ok(SubagentOutcome {
                role: req.role,
                model: ep.model,
                status: TerminalStatus::Cancelled.as_str().to_string(),
                output: String::new(),
            });
        }

        let turn = match lifecycle.begin_turn() {
            Ok(guard) => guard,
            Err(e) => {
                lifecycle.close();
                return Err(format!("subagent lifecycle error: {e}"));
            }
        };

        let child_read_only = parent_read_only || req.read_only || req.permission_profile.read_only();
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
        let res = super::run_loop_with_ctx(
            &mut ctx,
            &req.task,
            None,
            req.max_iterations.clamp(1, 25),
            true,
            &mut hooks,
            &mut jsonl,
            None,
        )
        .await;
        ctx.shutdown().await;

        let out = match res {
            Ok((output, status)) => {
                let terminal = TerminalStatus::from_loop_status(status, turn.is_cancelled());
                let effective = turn.finish(terminal);
                crate::audit_log::record_tool(
                    workspace,
                    "subagent",
                    &policy.decision,
                    "ok",
                    Some(&req.role),
                );
                Ok(SubagentOutcome {
                    role: req.role,
                    model: ep.model,
                    status: effective.as_str().to_string(),
                    output,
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
            },
            false,
            true,
            Arc::clone(&child),
        )
        .await
        .expect("pre-cancelled subagent returns cancelled outcome");
        assert_eq!(outcome.status, "cancelled");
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
}
