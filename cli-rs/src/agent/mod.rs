mod integrations;
pub mod llm;
mod sandbox;
mod tools;

use std::path::Path;

use serde_json::{json, Value};

use crate::args::Flags;

pub async fn run_from_flags(workspace: &Path, flags: &Flags, task: &str) -> i32 {
    let read_only = permission_read_only(flags);
    let auto_approve = flags.yes || flags.permission_profile.as_deref() == Some("autonomous");
    let max_iter = flags.max_iterations.unwrap_or(40);
    match run_agent(
        workspace,
        task,
        flags.session.as_deref(),
        max_iter,
        read_only,
        auto_approve,
        flags.json,
    )
    .await
    {
        Ok(reply) => {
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
            eprintln!("champ: {e}");
            1
        }
    }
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

async fn run_agent(
    workspace: &Path,
    task: &str,
    session_id: Option<&str>,
    max_iter: u32,
    read_only: bool,
    auto_approve: bool,
    json: bool,
) -> Result<String, String> {
    let ep = llm::resolve_endpoint()?;
    let tools = tools::tool_specs(read_only);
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
        let resp = llm::chat(&ep, &messages, &tools).await?;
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
            if json {
                println!("{}", json!({ "type": "assistant", "content": content }));
            } else {
                print!("{content}");
                if !content.ends_with('\n') {
                    println!();
                }
            }
            if let Ok(Some(rev_id)) = crate::review_cmd::record_agent_edits(workspace, &pending_edits)
            {
                eprintln!(
                    "champ: recorded review {rev_id} — \"champ review list\" to inspect"
                );
            }
            return Ok(content.to_string());
        }
        for call in tool_calls {
            let id = call.get("id").and_then(|v| v.as_str()).unwrap_or("call");
            let func = call.get("function").cloned().unwrap_or(json!({}));
            let name = func.get("name").and_then(|v| v.as_str()).unwrap_or("");
            let args_raw = func.get("arguments").and_then(|v| v.as_str()).unwrap_or("{}");
            let args: Value = serde_json::from_str(args_raw).unwrap_or(json!({}));
            let result =
                tools::execute(workspace, name, &args, auto_approve, &mut pending_edits).await;
            let content = match result {
                Ok(s) => s,
                Err(e) => format!("error: {e}"),
            };
            if json {
                println!(
                    "{}",
                    json!({ "type": "tool", "name": name, "content": content })
                );
            } else {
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