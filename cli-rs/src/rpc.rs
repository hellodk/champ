//! NDJSON RPC server (`champ --rpc`), compatible with `src/cli/rpc.ts`.

use std::io::{self, BufRead, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};

use serde_json::{json, Value};

use crate::agent::{self, llm, TurnHooks};
use crate::args::Flags;
use crate::mcp_client::McpHub;
use crate::session;

pub const RPC_PROTOCOL_VERSION: u32 = 1;

const MODES: &[&str] = &["agent", "ask", "manual", "plan", "composer"];

struct PendingApproval {
    token: String,
    tx: mpsc::Sender<bool>,
}

struct RpcRuntime {
    abort: Arc<AtomicBool>,
    busy: Mutex<bool>,
    mode: Mutex<String>,
    endpoint: Mutex<llm::LlmEndpoint>,
    session_id: Mutex<Option<String>>,
    approval: Mutex<Option<PendingApproval>>,
    approval_seq: Mutex<u32>,
    mcp: McpHub,
}

fn write_line(value: Value) {
    let mut out = io::stdout().lock();
    let _ = writeln!(out, "{value}");
    let _ = out.flush();
}

impl RpcRuntime {
    fn notify(&self, method: &str, params: Value) {
        write_line(json!({ "method": method, "params": params }));
    }

    fn reply_ok(&self, id: Option<Value>, result: Value) {
        write_line(json!({ "id": id, "ok": true, "result": result }));
    }

    fn reply_error(&self, id: Option<Value>, code: &str, message: &str) {
        write_line(json!({
            "id": id,
            "ok": false,
            "error": { "code": code, "message": message }
        }));
    }

    fn get_state(&self) -> Value {
        let model = self
            .endpoint
            .lock()
            .map(|e| e.model.clone())
            .unwrap_or_else(|_| "unknown".into());
        let mode = self
            .mode
            .lock()
            .map(|m| m.clone())
            .unwrap_or_else(|_| "agent".into());
        let session_id = self.session_id.lock().ok().and_then(|s| s.clone());
        let busy = *self.busy.lock().unwrap_or_else(|e| e.into_inner());
        json!({
            "aborting": self.abort.load(Ordering::SeqCst),
            "busy": busy,
            "mode": mode,
            "model": model,
            "sessionId": session_id,
            "workspace": "",
        })
    }
}

pub fn run_rpc_sync(workspace: &Path, flags: &Flags) -> i32 {
    let initial_ep = llm::resolve_endpoint().unwrap_or(llm::LlmEndpoint {
        base_url: "http://127.0.0.1:11434".into(),
        model: "unknown".into(),
        api_key: None,
    });
    let runtime = Arc::new(RpcRuntime {
        abort: Arc::new(AtomicBool::new(false)),
        busy: Mutex::new(false),
        mode: Mutex::new("agent".into()),
        endpoint: Mutex::new(initial_ep),
        session_id: Mutex::new(flags.session.clone()),
        approval: Mutex::new(None),
        approval_seq: Mutex::new(0),
        mcp: McpHub::connect_workspace(workspace),
    });

    let stdin = io::stdin();
    for line in stdin.lock().lines().map_while(Result::ok) {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let request: Value = match serde_json::from_str(trimmed) {
            Ok(v) => v,
            Err(_) => {
                runtime.notify("error", json!({ "message": "invalid JSON request" }));
                continue;
            }
        };
        let id = request.get("id").cloned();
        let method = request
            .get("method")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let params = request
            .get("params")
            .cloned()
            .unwrap_or(Value::Null);

        match method {
            "prompt" => handle_prompt(workspace, flags, Arc::clone(&runtime), id, &params),
            "abort" => handle_abort(Arc::clone(&runtime), id),
            "get_state" => {
                let mut state = runtime.get_state();
                if let Some(obj) = state.as_object_mut() {
                    obj.insert(
                        "workspace".into(),
                        Value::String(workspace.display().to_string()),
                    );
                    obj.insert("protocol".into(), json!(RPC_PROTOCOL_VERSION));
                }
                runtime.reply_ok(id, state);
            }
            "get_session" => handle_get_session(workspace, Arc::clone(&runtime), id),
            "set_model" => handle_set_model(Arc::clone(&runtime), id, &params),
            "set_mode" => handle_set_mode(Arc::clone(&runtime), id, &params),
            "list_tools" => {
                let read_only = flags.permission_profile.as_deref() == Some("read-only");
                let tools: Vec<Value> = crate::agent::tools::tool_specs(read_only, Some(&runtime.mcp))
                    .into_iter()
                    .filter_map(|t| {
                        t.get("function").map(|f| {
                            json!({
                                "name": f.get("name"),
                                "description": f.get("description"),
                            })
                        })
                    })
                    .collect();
                runtime.reply_ok(id, json!({ "tools": tools }));
            }
            "approve_tool" => handle_approve_tool(Arc::clone(&runtime), id, &params),
            other => {
                runtime.reply_error(
                    id,
                    "unknown_method",
                    &format!("unknown RPC method: {other}"),
                );
            }
        }
    }
    0
}

fn handle_abort(runtime: Arc<RpcRuntime>, id: Option<Value>) {
    let was_busy = runtime.abort.swap(true, Ordering::SeqCst);
    if let Ok(mut slot) = runtime.approval.lock() {
        if let Some(p) = slot.take() {
            let _ = p.tx.send(false);
        }
    }
    runtime.reply_ok(id, json!({ "aborted": was_busy }));
}

fn handle_get_session(workspace: &Path, runtime: Arc<RpcRuntime>, id: Option<Value>) {
    let session_id = runtime
        .session_id
        .lock()
        .ok()
        .and_then(|s| s.clone())
        .unwrap_or_default();
    if session_id.is_empty() {
        runtime.reply_ok(
            id,
            json!({ "sessionId": Value::Null, "messages": 0, "checkpoints": 0 }),
        );
        return;
    }
    match session::list_sessions(workspace) {
        Ok(sessions) => {
            if let Some(summary) = sessions.into_iter().find(|s| s.id == session_id) {
                runtime.reply_ok(
                    id,
                    json!({
                        "sessionId": summary.id,
                        "messages": summary.messages,
                        "checkpoints": summary.checkpoints,
                        "lastActivityAt": summary.last_activity_at,
                    }),
                );
            } else {
                runtime.reply_ok(
                    id,
                    json!({ "sessionId": session_id, "messages": 0, "checkpoints": 0 }),
                );
            }
        }
        Err(e) => runtime.reply_error(id, "internal_error", &e),
    }
}

fn handle_set_model(runtime: Arc<RpcRuntime>, id: Option<Value>, params: &Value) {
    let busy = *runtime.busy.lock().unwrap_or_else(|e| e.into_inner());
    if busy {
        runtime.reply_error(
            id,
            "busy",
            "cannot change the model while a prompt is running",
        );
        return;
    }
    let model = params.get("model").and_then(|v| v.as_str()).unwrap_or("").trim();
    if model.is_empty() {
        runtime.reply_error(id, "invalid_params", "set_model requires a model");
        return;
    }
    if params
        .get("provider")
        .is_some_and(|v| !v.is_null() && !v.is_string())
    {
        runtime.reply_error(id, "invalid_params", "provider must be a string");
        return;
    }
    match llm::update_default_model(model) {
        Ok(ep) => {
            if let Ok(mut slot) = runtime.endpoint.lock() {
                *slot = ep.clone();
            }
            runtime.reply_ok(id, json!({ "model": ep.model, "provider": "default" }));
        }
        Err(e) => runtime.reply_error(id, "internal_error", &e),
    }
}

fn handle_set_mode(runtime: Arc<RpcRuntime>, id: Option<Value>, params: &Value) {
    let busy = *runtime.busy.lock().unwrap_or_else(|e| e.into_inner());
    if busy {
        runtime.reply_error(
            id,
            "busy",
            "cannot change the mode while a prompt is running",
        );
        return;
    }
    let mode = params.get("mode").and_then(|v| v.as_str()).unwrap_or("");
    if !MODES.contains(&mode) {
        runtime.reply_error(
            id,
            "invalid_params",
            &format!("mode must be one of {}", MODES.join(", ")),
        );
        return;
    }
    if let Ok(mut slot) = runtime.mode.lock() {
        *slot = mode.to_string();
    }
    runtime.reply_ok(id, json!({ "mode": mode }));
}

fn handle_approve_tool(runtime: Arc<RpcRuntime>, id: Option<Value>, params: &Value) {
    let approved = match params.get("approved").and_then(|v| v.as_bool()) {
        Some(v) => v,
        None => {
            runtime.reply_error(
                id,
                "invalid_params",
                "approve_tool requires approved: boolean",
            );
            return;
        }
    };
    let token = params.get("token").and_then(|v| v.as_str());
    let mut slot = match runtime.approval.lock() {
        Ok(s) => s,
        Err(_) => {
            runtime.reply_error(id, "no_pending_approval", "no approval is pending");
            return;
        }
    };
    let Some(pending) = slot.take() else {
        runtime.reply_error(id, "no_pending_approval", "no approval is pending");
        return;
    };
    if let Some(expected) = token {
        if expected != pending.token {
            *slot = Some(pending);
            runtime.reply_error(
                id,
                "no_pending_approval",
                "approval token does not match",
            );
            return;
        }
    }
    let _ = pending.tx.send(approved);
    runtime.reply_ok(id, json!({ "approved": approved }));
}

fn handle_prompt(
    workspace: &Path,
    flags: &Flags,
    runtime: Arc<RpcRuntime>,
    id: Option<Value>,
    params: &Value,
) {
    let mut busy = runtime.busy.lock().expect("busy lock");
    if *busy {
        runtime.reply_error(id, "busy", "a prompt is already running");
        return;
    }
    let text = params
        .get("text")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    if text.is_empty() {
        runtime.reply_error(id, "invalid_params", "prompt requires a non-empty text");
        return;
    }
    *busy = true;
    drop(busy);

    runtime.abort.store(false, Ordering::SeqCst);
    let st = Arc::clone(&runtime);
    let flags = flags.clone();
    let ws = workspace.to_path_buf();
    let response_id = id.clone();
    let abort_flag = Arc::clone(&runtime.abort);

    let join = std::thread::spawn(move || {
        let rt = tokio::runtime::Runtime::new().expect("tokio");
        let mut seq = 0u32;
        let mut hooks = TurnHooks {
            on_text: Some(Box::new({
                let st = Arc::clone(&st);
                move |chunk| {
                    st.notify("message.delta", json!({ "text": chunk }));
                }
            })),
            on_tool_start: Some(Box::new({
                let st = Arc::clone(&st);
                move |tool_id, name, args| {
                    st.notify(
                        "tool.started",
                        json!({ "id": tool_id, "name": name, "arguments": args }),
                    );
                }
            })),
            on_tool_result: Some(Box::new({
                let st = Arc::clone(&st);
                move |tool_id, name, ok, output| {
                    let method = if ok { "tool.completed" } else { "tool.failed" };
                    st.notify(
                        method,
                        json!({ "id": tool_id, "name": name, "output": output }),
                    );
                }
            })),
            approve: Some(Box::new({
                let st = Arc::clone(&st);
                move |description| {
                    seq += 1;
                    let token = format!("approval-{seq}");
                    let (tx, rx) = mpsc::channel();
                    if let Ok(mut slot) = st.approval.lock() {
                        *slot = Some(PendingApproval {
                            token: token.clone(),
                            tx,
                        });
                    }
                    st.notify(
                        "approval.required",
                        json!({ "token": token, "description": description }),
                    );
                    rx.recv().unwrap_or(false)
                }
            })),
            abort: Some(Arc::clone(&abort_flag)),
        };
        let mut jsonl = None;
        let endpoint = st.endpoint.lock().ok().map(|e| e.clone());
        let mcp = &st.mcp;
        rt.block_on(agent::run_turn(
            &ws,
            &flags,
            &text,
            false,
            &mut hooks,
            &mut jsonl,
            endpoint.as_ref(),
            Some(mcp),
        ))
    });

    let outcome = join.join();
    {
        let mut busy = runtime.busy.lock().expect("busy lock");
        *busy = false;
    }
    if let Ok(mut slot) = runtime.approval.lock() {
        *slot = None;
    }

    match outcome {
        Ok(Ok((text, status))) => {
            let aborted = status == "cancelled" || runtime.abort.load(Ordering::SeqCst);
            let result = json!({
                "text": text,
                "status": if aborted { "cancelled" } else { status },
                "aborted": aborted,
            });
            runtime.reply_ok(response_id, result);
        }
        Ok(Err(e)) => {
            runtime.notify("error", json!({ "message": e }));
            runtime.reply_ok(
                response_id,
                json!({ "text": "", "status": "failed", "aborted": false, "error": e }),
            );
        }
        Err(_) => {
            runtime.reply_error(response_id, "internal_error", "prompt thread panicked");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::RPC_PROTOCOL_VERSION;

    #[test]
    fn rpc_protocol_version_matches_ts() {
        assert_eq!(RPC_PROTOCOL_VERSION, 1);
    }
}