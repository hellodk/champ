//! Native subagents (`delegate_task`) and multi-agent team runner (`champ team run`).

use std::fs;
use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::llm::{self, LlmEndpoint};
use super::{AgentRuntimeContext, TurnHooks};

pub const MAX_SUBAGENT_DEPTH: u8 = 3;

#[derive(Debug, Clone)]
pub struct SubagentRequest {
    pub role: String,
    pub task: String,
    pub read_only: bool,
    pub max_iterations: u32,
    pub model: Option<String>,
    pub depth: u8,
    pub session_policy_rules: Vec<crate::policy_cmd::PolicyRule>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SubagentOutcome {
    pub role: String,
    pub model: String,
    pub status: String,
    pub output: String,
}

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
    Box::pin(async move {
        if req.depth >= MAX_SUBAGENT_DEPTH {
            return Err(format!(
                "max subagent depth ({MAX_SUBAGENT_DEPTH}) reached for role {}",
                req.role
            ));
        }
        let layers = match crate::policy_cmd::load_policy_layers_struct(workspace, None) {
            Ok(l) => l.with_session_rules(&req.session_policy_rules),
            Err(e) => {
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

        let ep = if let Some(ref m) = req.model {
            llm::switch_endpoint_model(parent_ep, m)?
        } else {
            parent_ep.clone()
        };

        let child_read_only = parent_read_only || req.read_only;
        let system_prompt = format!(
            "You are a focused Champ subagent acting as '{}'. Complete the delegated task thoroughly using your tools and return a concise, factual summary of findings and changes.",
            req.role
        );
        let mut ctx = AgentRuntimeContext::new(workspace, ep.clone(), child_read_only, auto_approve)
            .await
            .with_subagent_depth(req.depth + 1)
            .with_system_prompt(system_prompt);
        ctx.session_policy_rules = req.session_policy_rules;
        let mut hooks = TurnHooks {
            abort,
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

        match res {
            Ok((output, status)) => {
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
                    status: status.to_string(),
                    output,
                })
            }
            Err(e) => {
                crate::audit_log::record_tool(
                    workspace,
                    "subagent",
                    &policy.decision,
                    "error",
                    Some(&e),
                );
                Err(e)
            }
        }
    })
}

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

pub async fn run_team(
    workspace: &Path,
    team_name: &str,
    task: &str,
    auto_approve: bool,
) -> Result<String, String> {
    let (code, stdout, stderr) = crate::team_runner::run_team_with_options(
        workspace,
        team_name,
        task,
        auto_approve,
        crate::team_runner::TeamRunOptions::default(),
        None,
    )
    .await?;
    if code == crate::team_runner::EXIT_OK {
        Ok(stdout)
    } else if !stderr.is_empty() {
        Err(stderr)
    } else {
        Err(stdout)
    }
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
                max_iterations: 2,
                model: None,
                depth: 0,
                session_policy_rules: Vec::new(),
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
}
