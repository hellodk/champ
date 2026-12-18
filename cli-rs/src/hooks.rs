//! Operator lifecycle hooks (`PreToolUse`, `PostToolUse`, `SessionStart`, `SessionEnd`).

use std::fs;
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::io::AsyncWriteExt;
use tokio::process::Command;

use crate::config_cmd::champ_home;

const HOOK_TIMEOUT_MS: u64 = 5_000;
const HOOK_DENY_EXIT: i32 = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum HookEvent {
    PreToolUse,
    PostToolUse,
    SessionStart,
    SessionEnd,
}

impl HookEvent {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::PreToolUse => "PreToolUse",
            Self::PostToolUse => "PostToolUse",
            Self::SessionStart => "SessionStart",
            Self::SessionEnd => "SessionEnd",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HookDefinition {
    pub event: HookEvent,
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub matcher: Option<String>,
}

fn parse_hooks_file(path: &Path) -> Vec<HookDefinition> {
    let Ok(raw) = fs::read_to_string(path) else {
        return Vec::new();
    };
    let Ok(val) = serde_json::from_str::<Value>(&raw) else {
        return Vec::new();
    };
    let Some(arr) = val.get("hooks").and_then(|v| v.as_array()) else {
        return Vec::new();
    };
    arr.iter()
        .filter_map(|item| serde_json::from_value::<HookDefinition>(item.clone()).ok())
        .filter(|h| !h.command.trim().is_empty())
        .collect()
}

pub fn load_hook_definitions(workspace: &Path) -> Vec<HookDefinition> {
    let mut hooks = Vec::new();
    hooks.extend(parse_hooks_file(&champ_home().join(".champ").join("hooks.json")));
    if crate::security::is_workspace_trusted(workspace) {
        hooks.extend(parse_hooks_file(&workspace.join(".champ").join("hooks.json")));
        hooks.extend(crate::plugins::load_plugin_hooks(workspace));
    }
    hooks
}

#[derive(Debug, Clone, Default)]
pub struct HookRunResult {
    pub blocked: Option<String>,
}

async fn run_hook_command(def: &HookDefinition, payload: &Value) -> HookRunResult {
    let mut cmd = Command::new(&def.command);
    cmd.args(&def.args)
        .kill_on_drop(true)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    crate::security::strip_sensitive_env_tokio(&mut cmd);
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            return HookRunResult {
                blocked: Some(format!("Hook failed to start: {e}")),
            }
        }
    };
    let stdin = child.stdin.take();
    let body = payload.to_string();
    let run_fut = async {
        if let Some(mut s) = stdin {
            let _ = s.write_all(body.as_bytes()).await;
            let _ = s.shutdown().await;
        }
        child.wait_with_output().await
    };
    match tokio::time::timeout(Duration::from_millis(HOOK_TIMEOUT_MS), run_fut).await {
        Ok(Ok(out)) => {
            if out.status.code() == Some(HOOK_DENY_EXIT) {
                let reason = String::from_utf8_lossy(&out.stderr).trim().to_string();
                return HookRunResult {
                    blocked: Some(if reason.is_empty() {
                        "Hook denied this action.".into()
                    } else {
                        reason
                    }),
                };
            }
            HookRunResult::default()
        }
        Ok(Err(e)) => HookRunResult {
            blocked: Some(format!("Hook error: {e}")),
        },
        Err(_) => HookRunResult {
            blocked: Some(format!("Hook timed out after {HOOK_TIMEOUT_MS}ms")),
        },
    }
}

pub async fn run_tool_hooks(
    event: HookEvent,
    tool: &str,
    args: &Value,
    workspace: &Path,
) -> HookRunResult {
    let defs: Vec<HookDefinition> = load_hook_definitions(workspace)
        .into_iter()
        .filter(|d| d.event == event)
        .filter(|d| {
            d.matcher
                .as_deref()
                .is_none_or(|m| m.is_empty() || m == "*" || m == tool)
        })
        .collect();
    if defs.is_empty() {
        return HookRunResult::default();
    }
    let payload = json!({
        "event": event.as_str(),
        "tool": tool,
        "args": args,
        "workspaceRoot": workspace.display().to_string()
    });
    for def in defs {
        let res = run_hook_command(&def, &payload).await;
        if res.blocked.is_some() {
            return res;
        }
    }
    HookRunResult::default()
}

pub async fn run_session_hooks(event: HookEvent, session_id: Option<&str>, workspace: &Path) {
    let defs: Vec<HookDefinition> = load_hook_definitions(workspace)
        .into_iter()
        .filter(|d| d.event == event)
        .collect();
    if defs.is_empty() {
        return;
    }
    let payload = json!({
        "event": event.as_str(),
        "sessionId": session_id,
        "workspaceRoot": workspace.display().to_string()
    });
    for def in defs {
        let _ = run_hook_command(&def, &payload).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn pre_tool_use_exit_2_blocks_tool() {
        let _guard = crate::security::TEST_ENV_LOCK.lock().unwrap();
        let ws = std::env::temp_dir().join(format!("champ-hooks-{}", std::process::id()));
        let _ = fs::remove_dir_all(&ws);
        fs::create_dir_all(ws.join(".champ")).unwrap();
        fs::write(
            ws.join(".champ/hooks.json"),
            r#"{"hooks":[{"event":"PreToolUse","command":"sh","args":["-c","echo blocked-by-hook >&2; exit 2"]}]}"#,
        )
        .unwrap();

        // Untrusted workspace must ignore repo hooks.json.
        std::env::remove_var("CHAMP_TRUST_WORKSPACE");
        let untrusted = run_tool_hooks(HookEvent::PreToolUse, "write_file", &json!({}), &ws).await;
        assert!(untrusted.blocked.is_none());

        std::env::set_var("CHAMP_TRUST_WORKSPACE", "1");
        let res = run_tool_hooks(HookEvent::PreToolUse, "write_file", &json!({}), &ws).await;
        std::env::remove_var("CHAMP_TRUST_WORKSPACE");
        assert_eq!(res.blocked.as_deref(), Some("blocked-by-hook"));
        let _ = fs::remove_dir_all(&ws);
    }
}
