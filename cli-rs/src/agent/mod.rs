mod integrations;
pub mod jsonl;
pub mod llm;
mod sandbox;
pub mod tools;

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use serde_json::{json, Value};

use crate::args::Flags;

pub struct TurnHooks {
    pub on_text: Option<Box<dyn FnMut(&str) + Send>>,
    pub on_tool_start: Option<Box<dyn FnMut(&str, &str, &Value) + Send>>,
    pub on_tool_result: Option<Box<dyn FnMut(&str, &str, bool, &str) + Send>>,
    pub approve: Option<Box<dyn FnMut(&str) -> bool + Send>>,
    pub abort: Option<Arc<AtomicBool>>,
}

impl Default for TurnHooks {
    fn default() -> Self {
        Self {
            on_text: None,
            on_tool_start: None,
            on_tool_result: None,
            approve: None,
            abort: None,
        }
    }
}

pub async fn run_from_flags(workspace: &Path, flags: &Flags, task: &str) -> i32 {
    let mut hooks = TurnHooks::default();
    let mut jsonl_sink = if flags.json {
        Some(jsonl::JsonlEventSink::new())
    } else {
        None
    };
    let headless = flags.json || flags.rpc || !stdin_is_tty();
    match run_turn(
        workspace,
        flags,
        task,
        headless,
        &mut hooks,
        &mut jsonl_sink,
        None,
        None,
    )
    .await {
        Ok((reply, _status)) => {
            let model = llm::resolve_endpoint()
                .map(|e| e.model)
                .unwrap_or_else(|_| "unknown".into());
            let _ = crate::session_log::append_agent_turn(
                workspace,
                flags.session.as_deref(),
                &model,
                task,
                &reply,
            );
            0
        }
        Err(e) => {
            if let Some(sink) = jsonl_sink.as_mut() {
                let _ = sink.error(&e);
                let _ = sink.session_completed("failed");
            }
            eprintln!("champ: {e}");
            1
        }
    }
}

pub async fn run_turn(
    workspace: &Path,
    flags: &Flags,
    task: &str,
    headless: bool,
    hooks: &mut TurnHooks,
    jsonl: &mut Option<jsonl::JsonlEventSink>,
    endpoint: Option<&llm::LlmEndpoint>,
    mcp: Option<&crate::mcp_client::McpHub>,
) -> Result<(String, &'static str), String> {
    let read_only = permission_read_only(flags);
    let auto_approve = flags.yes || flags.permission_profile.as_deref() == Some("autonomous");
    let max_iter = flags.max_iterations.unwrap_or(40);
    let ep = if let Some(e) = endpoint {
        e.clone()
    } else {
        match llm::resolve_endpoint() {
            Ok(e) => e,
            Err(e) => return Err(e),
        }
    };
    if let Some(sink) = jsonl.as_mut() {
        let _ = sink.start_session(
            &workspace.display().to_string(),
            flags.session.as_deref(),
            Some(&ep.model),
            flags
                .mode
                .as_ref()
                .map(|m| format!("{m:?}"))
                .unwrap_or_else(|| "oneshot".into())
                .as_str(),
        );
    }
    let result = run_agent_loop(
        workspace,
        &ep,
        task,
        flags.session.as_deref(),
        max_iter,
        read_only,
        auto_approve,
        headless,
        hooks,
        jsonl,
        mcp,
    )
    .await;
    if let Some(sink) = jsonl.as_mut() {
        match &result {
            Ok(_) => {
                let _ = sink.session_completed("completed");
            }
            Err(msg) => {
                let _ = sink.error(msg);
                let _ = sink.session_completed("failed");
            }
        }
    }
    result
}

fn permission_read_only(flags: &Flags) -> bool {
    if flags.permission_profile.as_deref() == Some("read-only") {
        return true;
    }
    if std::env::var("CHAMP_PERMISSION_PROFILE").ok().as_deref() == Some("read-only") {
        return true;
    }
    false
}

fn stdin_is_tty() -> bool {
    use std::io::IsTerminal;
    std::io::stdin().is_terminal()
}

async fn run_agent_loop(
    workspace: &Path,
    ep: &llm::LlmEndpoint,
    task: &str,
    session_id: Option<&str>,
    max_iter: u32,
    read_only: bool,
    auto_approve: bool,
    headless: bool,
    hooks: &mut TurnHooks,
    jsonl: &mut Option<jsonl::JsonlEventSink>,
    mcp: Option<&crate::mcp_client::McpHub>,
) -> Result<(String, &'static str), String> {
    let tools = tools::tool_specs(read_only, mcp);
    let mut pending_edits: Vec<crate::review_cmd::PendingEdit> = Vec::new();
    let mut messages: Vec<Value> = vec![json!({
        "role": "system",
        "content": "You are Champ, a security-conscious coding agent. Use tools to read the repo, search docs/architecture, query Jira/Confluence when configured, and propose changes. Prefer search_docs and architecture_overview before guessing. Do not exfiltrate secrets."
    })];
    if let Some(id) = session_id.filter(|s| crate::session::is_valid_session_id(s)) {
        let replay = crate::session::load_session_replay(workspace, id)?;
        if replay.resume_system.is_some() || !replay.messages.is_empty() {
            eprintln!(
                "champ: resumed session {id} ({n} message(s) in context)",
                n = replay.messages.len()
            );
        }
        if let Some(ctx) = replay.resume_system {
            messages.push(json!({ "role": "system", "content": ctx }));
        }
        messages.extend(replay.messages);
    } else if let Some(id) = session_id {
        return Err(format!("invalid session id: {id}"));
    }
    messages.push(json!({ "role": "user", "content": task }));

    for _ in 0..max_iter {
        if hooks
            .abort
            .as_ref()
            .is_some_and(|f| f.load(Ordering::SeqCst))
        {
            return Ok(("".into(), "cancelled"));
        }
        let resp = match llm::chat(ep, &messages, &tools).await {
            Ok(r) => r,
            Err(e) => {
                if let Some(sink) = jsonl.as_mut() {
                    let _ = sink.error(&e);
                }
                if let Some(cb) = hooks.on_text.as_mut() {
                    cb("");
                }
                return Err(e);
            }
        };
        let choice = resp
            .get("choices")
            .and_then(|c| c.as_array())
            .and_then(|a| a.first())
            .ok_or_else(|| "LLM returned no choices".to_string())?;
        let message = choice.get("message").cloned().unwrap_or(json!({}));
        messages.push(message.clone());
        let tool_calls = message
            .get("tool_calls")
            .and_then(|t| t.as_array())
            .cloned()
            .unwrap_or_default();
        if tool_calls.is_empty() {
            let content = message
                .get("content")
                .and_then(|c| c.as_str())
                .unwrap_or("");
            if let Some(sink) = jsonl.as_mut() {
                let _ = sink.message_delta(content);
                let _ = sink.message_completed(content, "completed");
            } else if let Some(cb) = hooks.on_text.as_mut() {
                cb(content);
            } else {
                print!("{content}");
                if !content.ends_with('\n') {
                    println!();
                }
            }
            if let Ok(Some(rev_id)) =
                crate::review_cmd::record_agent_edits(workspace, &pending_edits)
            {
                eprintln!(
                    "champ: recorded review {rev_id} — \"champ review list\" to inspect"
                );
            }
            return Ok((content.to_string(), "success"));
        }
        for call in tool_calls {
            if hooks
                .abort
                .as_ref()
                .is_some_and(|f| f.load(Ordering::SeqCst))
            {
                return Ok(("".into(), "cancelled"));
            }
            let id = call.get("id").and_then(|v| v.as_str()).unwrap_or("call");
            let func = call.get("function").cloned().unwrap_or(json!({}));
            let name = func.get("name").and_then(|v| v.as_str()).unwrap_or("");
            let args_raw = func.get("arguments").and_then(|v| v.as_str()).unwrap_or("{}");
            let args: Value = serde_json::from_str(args_raw).unwrap_or(json!({}));
            if let Some(sink) = jsonl.as_ref() {
                let _ = sink.tool_started(id, name, &args);
            }
            if let Some(cb) = hooks.on_tool_start.as_mut() {
                cb(id, name, &args);
            }
            let result = {
                let approve_cb = hooks
                    .approve
                    .as_mut()
                    .map(|b| b.as_mut() as &mut dyn FnMut(&str) -> bool);
                tools::execute(
                    workspace,
                    name,
                    &args,
                    auto_approve,
                    headless,
                    approve_cb,
                    &mut pending_edits,
                    mcp,
                )
                .await
            };
            let (ok, content) = match &result {
                Ok(s) => (true, s.clone()),
                Err(e) => (false, format!("error: {e}")),
            };
            if let Some(sink) = jsonl.as_ref() {
                if ok {
                    let _ = sink.tool_completed(id, name, &content);
                } else {
                    let _ = sink.tool_failed(id, name, &content);
                }
            }
            if let Some(cb) = hooks.on_tool_result.as_mut() {
                cb(id, name, ok, &content);
            } else if jsonl.is_none() {
                eprintln!("[tool] {name}");
            }
            messages.push(json!({
                "role": "tool",
                "tool_call_id": id,
                "content": content
            }));
        }
    }
    if let Ok(Some(rev_id)) = crate::review_cmd::record_agent_edits(workspace, &pending_edits) {
        eprintln!(
            "champ: recorded review {rev_id} — \"champ review list\" to inspect"
        );
    }
    Err("max iterations reached".into())
}