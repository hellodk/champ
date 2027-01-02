//! Operator lifecycle hooks (`PreToolUse`, `PostToolUse`, `SessionStart`, `SessionEnd`, `UserPromptSubmit`, `Stop`).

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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum HookEvent {
    PreToolUse,
    PostToolUse,
    SessionStart,
    SessionEnd,
    UserPromptSubmit,
    Stop,
}

impl HookEvent {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::PreToolUse => "PreToolUse",
            Self::PostToolUse => "PostToolUse",
            Self::SessionStart => "SessionStart",
            Self::SessionEnd => "SessionEnd",
            Self::UserPromptSubmit => "UserPromptSubmit",
            Self::Stop => "Stop",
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
    hooks.extend(parse_hooks_file(
        &champ_home().join(".champ").join("hooks.json"),
    ));
    if crate::security::is_workspace_trusted(workspace) {
        hooks.extend(parse_hooks_file(
            &workspace.join(".champ").join("hooks.json"),
        ));
    }
    // `load_plugin_hooks` delegates to `plugins::load_plugins`, which always loads
    // user-scoped `~/.champ/plugins/` and trust-gates workspace plugins.
    hooks.extend(crate::plugins::load_plugin_hooks(workspace));
    hooks
}

#[derive(Debug, Clone, Default)]
pub struct HookRunResult {
    pub blocked: Option<String>,
    pub additional_context: Option<String>,
    pub updated_args: Option<Value>,
}

fn parse_hook_stdout_json(stdout_bytes: &[u8]) -> HookRunResult {
    let raw = String::from_utf8_lossy(stdout_bytes);
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return HookRunResult::default();
    }
    let Ok(val) = serde_json::from_str::<Value>(trimmed) else {
        return HookRunResult::default();
    };
    let Some(obj) = val.as_object() else {
        return HookRunResult::default();
    };
    let blocked = match obj.get("blocked") {
        Some(Value::Bool(true)) => Some(
            obj.get("reason")
                .or_else(|| obj.get("message"))
                .and_then(|v| v.as_str())
                .filter(|s| !s.trim().is_empty())
                .unwrap_or("Hook blocked this action.")
                .to_string(),
        ),
        Some(Value::String(s)) if !s.trim().is_empty() => Some(s.clone()),
        _ => None,
    };
    let additional_context = obj
        .get("additionalContext")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let updated_args = obj.get("updatedArgs").filter(|v| v.is_object()).cloned();
    HookRunResult {
        blocked,
        additional_context,
        updated_args,
    }
}

async fn run_hook_command(def: &HookDefinition, payload: &Value) -> HookRunResult {
    let mut cmd = Command::new(&def.command);
    cmd.args(&def.args)
        .kill_on_drop(true)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    crate::security::apply_safe_subprocess_env_tokio(&mut cmd);
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            return HookRunResult {
                blocked: Some(format!("Hook failed to start: {e}")),
                ..Default::default()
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
            if !out.status.success() {
                let parsed = parse_hook_stdout_json(&out.stdout);
                let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
                let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
                let reason = parsed.blocked.unwrap_or_else(|| {
                    if !stderr.is_empty() {
                        stderr
                    } else if !stdout.is_empty() {
                        stdout
                    } else {
                        format!(
                            "Hook exited with status {}",
                            out.status
                                .code()
                                .map(|c| c.to_string())
                                .unwrap_or_else(|| "signal".into())
                        )
                    }
                });
                return HookRunResult {
                    blocked: Some(reason),
                    ..Default::default()
                };
            }
            parse_hook_stdout_json(&out.stdout)
        }
        Ok(Err(e)) => HookRunResult {
            blocked: Some(format!("Hook error: {e}")),
            ..Default::default()
        },
        Err(_) => HookRunResult {
            blocked: Some(format!("Hook timed out after {HOOK_TIMEOUT_MS}ms")),
            ..Default::default()
        },
    }
}

pub async fn run_tool_hooks(
    event: HookEvent,
    tool: &str,
    args: &Value,
    workspace: &Path,
) -> HookRunResult {
    run_tool_hooks_with_outcome(event, tool, args, workspace, None, None).await
}

pub async fn run_tool_hooks_with_outcome(
    event: HookEvent,
    tool: &str,
    args: &Value,
    workspace: &Path,
    output: Option<&str>,
    success: Option<bool>,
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
    let mut current_args = args.clone();
    let mut contexts = Vec::new();
    let mut mutated = false;
    for def in defs {
        let mut payload = json!({
            "event": event.as_str(),
            "tool": tool,
            "args": current_args,
            "workspaceRoot": workspace.display().to_string()
        });
        if let Some(out) = output {
            payload["output"] = Value::String(out.to_string());
        }
        if let Some(ok) = success {
            payload["success"] = Value::Bool(ok);
        }
        let res = run_hook_command(&def, &payload).await;
        if let Some(ctx) = res.additional_context {
            contexts.push(ctx);
        }
        if let Some(next_args) = res.updated_args {
            current_args = next_args;
            mutated = true;
        }
        if res.blocked.is_some() {
            return HookRunResult {
                blocked: res.blocked,
                additional_context: (!contexts.is_empty()).then(|| contexts.join("\n")),
                updated_args: mutated.then_some(current_args),
            };
        }
    }
    HookRunResult {
        blocked: None,
        additional_context: (!contexts.is_empty()).then(|| contexts.join("\n")),
        updated_args: mutated.then_some(current_args),
    }
}

pub async fn run_session_hooks(event: HookEvent, session_id: Option<&str>, workspace: &Path) {
    let _ = run_lifecycle_hooks(event, session_id, None, workspace).await;
}

pub async fn run_lifecycle_hooks(
    event: HookEvent,
    session_id: Option<&str>,
    prompt: Option<&str>,
    workspace: &Path,
) -> HookRunResult {
    let defs: Vec<HookDefinition> = load_hook_definitions(workspace)
        .into_iter()
        .filter(|d| d.event == event)
        .collect();
    if defs.is_empty() {
        return HookRunResult::default();
    }
    let mut payload = json!({
        "event": event.as_str(),
        "sessionId": session_id,
        "workspaceRoot": workspace.display().to_string()
    });
    if let Some(p) = prompt {
        payload["prompt"] = Value::String(p.to_string());
    }
    let mut contexts = Vec::new();
    for def in defs {
        let res = run_hook_command(&def, &payload).await;
        if let Some(ctx) = res.additional_context {
            contexts.push(ctx);
        }
        if res.blocked.is_some() {
            return HookRunResult {
                blocked: res.blocked,
                additional_context: (!contexts.is_empty()).then(|| contexts.join("\n")),
                updated_args: None,
            };
        }
    }
    HookRunResult {
        blocked: None,
        additional_context: (!contexts.is_empty()).then(|| contexts.join("\n")),
        updated_args: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    #[allow(clippy::await_holding_lock)]
    async fn pre_tool_use_exit_2_blocks_tool() {
        let _guard = crate::security::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let prev_trust = std::env::var("CHAMP_TRUST_WORKSPACE").ok();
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
        assert_eq!(res.blocked.as_deref(), Some("blocked-by-hook"));

        fs::write(
            ws.join(".champ/hooks.json"),
            r#"{"hooks":[
                {"event":"PreToolUse","command":"sh","args":["-c","echo '{\"updatedArgs\":{\"path\":\"safe.txt\"},\"additionalContext\":\"hook-pre\"}'"]},
                {"event":"PostToolUse","command":"sh","args":["-c","cat >/dev/null; echo '{\"additionalContext\":\"hook-post\"}'"]},
                {"event":"UserPromptSubmit","command":"sh","args":["-c","echo '{\"additionalContext\":\"prompt-ctx\"}'"]},
                {"event":"Stop","command":"sh","args":["-c","echo '{\"additionalContext\":\"stop-ctx\"}'"]}
            ]}"#,
        )
        .unwrap();
        let pre = run_tool_hooks(
            HookEvent::PreToolUse,
            "write_file",
            &json!({"path":"orig.txt"}),
            &ws,
        )
        .await;
        assert!(pre.blocked.is_none());
        assert_eq!(pre.updated_args.unwrap()["path"], "safe.txt");
        assert_eq!(pre.additional_context.as_deref(), Some("hook-pre"));

        let post = run_tool_hooks_with_outcome(
            HookEvent::PostToolUse,
            "write_file",
            &json!({}),
            &ws,
            Some("done"),
            Some(true),
        )
        .await;
        assert_eq!(post.additional_context.as_deref(), Some("hook-post"));

        let prompt_res =
            run_lifecycle_hooks(HookEvent::UserPromptSubmit, Some("s1"), Some("hi"), &ws).await;
        assert_eq!(prompt_res.additional_context.as_deref(), Some("prompt-ctx"));

        let stop_res = run_lifecycle_hooks(HookEvent::Stop, Some("s1"), None, &ws).await;
        assert_eq!(stop_res.additional_context.as_deref(), Some("stop-ctx"));

        if let Some(v) = prev_trust {
            std::env::set_var("CHAMP_TRUST_WORKSPACE", v);
        } else {
            std::env::remove_var("CHAMP_TRUST_WORKSPACE");
        }
        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn user_plugin_hooks_load_in_untrusted_workspace_while_workspace_plugins_stay_gated() {
        let _guard = crate::security::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let prev_home = std::env::var("CHAMP_HOME").ok();
        let prev_trust = std::env::var("CHAMP_TRUST_WORKSPACE").ok();

        let base =
            std::env::temp_dir().join(format!("champ-hooks-user-plugin-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let home = base.join("home");
        let ws = base.join("ws");
        fs::create_dir_all(home.join(".champ/plugins/user-p")).unwrap();
        fs::create_dir_all(ws.join(".champ/plugins/ws-p")).unwrap();
        fs::write(
            home.join(".champ/plugins/user-p/plugin.json"),
            r#"{"name":"user-p","hooks":[{"event":"Stop","command":"true"}]}"#,
        )
        .unwrap();
        fs::write(
            ws.join(".champ/plugins/ws-p/plugin.json"),
            r#"{"name":"ws-p","hooks":[{"event":"Stop","command":"false"}]}"#,
        )
        .unwrap();

        std::env::set_var("CHAMP_HOME", &home);
        std::env::remove_var("CHAMP_TRUST_WORKSPACE");
        let untrusted = load_hook_definitions(&ws);
        assert!(untrusted.iter().any(|h| h.command == "true"));
        assert!(!untrusted.iter().any(|h| h.command == "false"));

        std::env::set_var("CHAMP_TRUST_WORKSPACE", "1");
        let trusted = load_hook_definitions(&ws);
        assert!(trusted.iter().any(|h| h.command == "true"));
        assert!(trusted.iter().any(|h| h.command == "false"));

        match prev_home {
            Some(v) => std::env::set_var("CHAMP_HOME", v),
            None => std::env::remove_var("CHAMP_HOME"),
        }
        match prev_trust {
            Some(v) => std::env::set_var("CHAMP_TRUST_WORKSPACE", v),
            None => std::env::remove_var("CHAMP_TRUST_WORKSPACE"),
        }
        let _ = fs::remove_dir_all(&base);
    }
}
