//! NDJSON RPC server (`champ --rpc`), compatible with `src/cli/rpc.ts` + runtime parity extensions.

use std::io::{self, BufRead, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

use crate::agent::llm::list_configured_models;
use crate::agent::{self, llm, AgentRuntimeContext, TurnHooks};
use crate::args::Flags;
use crate::session;

pub const RPC_PROTOCOL_VERSION: u32 = 1;

const MODES: &[&str] = &[
    "agent",
    "ask",
    "manual",
    "plan",
    "composer",
    "read-only",
    "supervised",
    "autonomous",
];

struct PendingApproval {
    token: String,
    tx: mpsc::Sender<bool>,
}

#[derive(Clone)]
struct RpcSnapshot {
    model: String,
    provider: String,
    tools: Vec<Value>,
    mcp_servers: Value,
    lsp_servers: Value,
}

struct RpcRuntime {
    rt: Arc<tokio::runtime::Runtime>,
    ctx: Arc<tokio::sync::Mutex<AgentRuntimeContext>>,
    snapshot: Mutex<RpcSnapshot>,
    abort: Arc<AtomicBool>,
    busy: Mutex<bool>,
    mode: Mutex<String>,
    session_id: Mutex<Option<String>>,
    approval: Mutex<Option<PendingApproval>>,
    write_lock: Mutex<()>,
}

struct BusyResetGuard {
    st: Arc<RpcRuntime>,
}

impl Drop for BusyResetGuard {
    fn drop(&mut self) {
        if let Ok(mut b) = self.st.busy.lock() {
            *b = false;
        }
        if let Ok(mut slot) = self.st.approval.lock() {
            *slot = None;
        }
    }
}

impl RpcRuntime {
    fn write_line(&self, value: Value) {
        let _guard = self.write_lock.lock().expect("write lock");
        let mut out = io::stdout().lock();
        let _ = writeln!(out, "{value}");
        let _ = out.flush();
    }

    fn notify(&self, method: &str, params: Value) {
        self.write_line(json!({ "method": method, "params": params }));
    }

    fn reply_ok(&self, id: Option<Value>, result: Value) {
        self.write_line(json!({ "id": id, "ok": true, "result": result }));
    }

    fn reply_error(&self, id: Option<Value>, code: &str, message: &str) {
        self.write_line(json!({
            "id": id,
            "ok": false,
            "error": { "code": code, "message": message }
        }));
    }

    async fn refresh_snapshot_from_ctx(&self, g: &AgentRuntimeContext) {
        let tools = g
            .tool_specs()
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
        let mcp_servers = json!(g.mcp.statuses());
        let lsp_servers = json!(g.lsp.statuses().await);
        if let Ok(mut snap) = self.snapshot.lock() {
            snap.model = g.endpoint.model.clone();
            snap.provider = g.endpoint.kind.as_str().to_string();
            snap.tools = tools;
            snap.mcp_servers = mcp_servers;
            snap.lsp_servers = lsp_servers;
        }
    }

    fn get_state(&self, workspace: &Path) -> Value {
        let snap = self.snapshot.lock().expect("snapshot lock").clone();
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
            "protocol": RPC_PROTOCOL_VERSION,
            "mode": mode,
            "provider": snap.provider,
            "model": snap.model,
            "sessionId": session_id,
            "workspace": workspace.display().to_string(),
        })
    }
}

fn default_session_id() -> String {
    let ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    format!("rust_{ms}")
}

pub fn run_rpc_sync(workspace: &Path, flags: &Flags) -> i32 {
    let rt = Arc::new(tokio::runtime::Runtime::new().expect("tokio"));
    let initial_ep = agent::resolve_flags_endpoint(flags).unwrap_or_else(|_| llm::LlmEndpoint {
        id: "default".into(),
        name: "default".into(),
        kind: llm::ProviderKind::Ollama,
        base_url: "http://127.0.0.1:11434".into(),
        model: "unknown".into(),
        api_key: None,
        capabilities: llm::detect_capabilities(llm::ProviderKind::Ollama, "unknown", None),
    });
    let ro = agent::permission_read_only(flags);
    let auto = flags.yes || flags.permission_profile.as_deref() == Some("autonomous");
    let mut ctx = rt.block_on(AgentRuntimeContext::new(workspace, initial_ep, ro, auto));
    if let Some(id) = flags.session.as_deref() {
        let _ = ctx.load_session(id);
    } else {
        ctx.session_id = Some(default_session_id());
    }
    let session_id = ctx.session_id.clone();

    let init_tools = ctx
        .tool_specs()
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
    let init_mcp = json!(ctx.mcp.statuses());
    let init_lsp = json!(rt.block_on(ctx.lsp.statuses()));
    let init_snap = RpcSnapshot {
        model: ctx.endpoint.model.clone(),
        provider: ctx.endpoint.kind.as_str().to_string(),
        tools: init_tools,
        mcp_servers: init_mcp,
        lsp_servers: init_lsp,
    };

    let initial_mode = if ro {
        "ask".to_string()
    } else if auto {
        "autonomous".to_string()
    } else {
        "agent".to_string()
    };

    let runtime = Arc::new(RpcRuntime {
        rt: Arc::clone(&rt),
        ctx: Arc::new(tokio::sync::Mutex::new(ctx)),
        snapshot: Mutex::new(init_snap),
        abort: Arc::new(AtomicBool::new(false)),
        busy: Mutex::new(false),
        mode: Mutex::new(initial_mode),
        session_id: Mutex::new(session_id),
        approval: Mutex::new(None),
        write_lock: Mutex::new(()),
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
        let method = request.get("method").and_then(|v| v.as_str()).unwrap_or("");
        let params = request.get("params").cloned().unwrap_or(Value::Null);

        match method {
            "prompt" => handle_prompt(flags, Arc::clone(&runtime), id, &params),
            "abort" => handle_abort(Arc::clone(&runtime), id),
            "get_state" => runtime.reply_ok(id, runtime.get_state(workspace)),
            "get_session" => handle_get_session(workspace, Arc::clone(&runtime), id),
            "set_model" => handle_set_model(Arc::clone(&runtime), id, &params),
            "set_mode" => handle_set_mode(Arc::clone(&runtime), id, &params),
            "compact" => {
                let is_busy = *runtime.busy.lock().unwrap_or_else(|e| e.into_inner());
                if is_busy {
                    runtime.reply_error(id, "busy", "cannot compact while a prompt is running");
                    continue;
                }
                let report = rt.block_on(async {
                    let mut g = runtime.ctx.lock().await;
                    let rep = g.compact(true).await;
                    runtime.refresh_snapshot_from_ctx(&g).await;
                    rep
                });
                runtime.reply_ok(
                    id,
                    json!({
                        "compacted": report.compacted,
                        "droppedCount": report.dropped_count,
                        "tokensBefore": report.tokens_before,
                        "tokensAfter": report.tokens_after,
                        "summary": report.summary
                    }),
                );
            }
            "list_models" => {
                runtime.reply_ok(id, json!({ "models": list_configured_models() }));
            }
            "list_mcp" => {
                let servers = runtime.snapshot.lock().expect("snap").mcp_servers.clone();
                runtime.reply_ok(id, json!({ "servers": servers }));
            }
            "list_lsp" => {
                let servers = runtime.snapshot.lock().expect("snap").lsp_servers.clone();
                runtime.reply_ok(id, json!({ "servers": servers }));
            }
            "list_tools" => {
                let tools = runtime.snapshot.lock().expect("snap").tools.clone();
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

    runtime.abort.store(true, Ordering::SeqCst);
    rt.block_on(async {
        runtime.ctx.lock().await.shutdown().await;
    });
    0
}

fn handle_abort(runtime: Arc<RpcRuntime>, id: Option<Value>) {
    let was_busy = *runtime.busy.lock().unwrap_or_else(|e| e.into_inner());
    runtime.abort.store(true, Ordering::SeqCst);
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
    let model = params
        .get("model")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    if model.is_empty() {
        runtime.reply_error(id, "invalid_params", "set_model requires a model");
        return;
    }
    let provider_opt = match params.get("provider") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => {
            let t = s.trim();
            if t.is_empty() {
                None
            } else {
                Some(t.to_string())
            }
        }
        Some(_) => {
            runtime.reply_error(id, "invalid_params", "provider must be a string");
            return;
        }
    };
    let target = match provider_opt {
        Some(p) if !model.contains('/') => format!("{p}/{model}"),
        _ => model,
    };
    let res = runtime.rt.block_on(async {
        let mut g = runtime.ctx.lock().await;
        let out = g.switch_model(&target);
        if out.is_ok() {
            runtime.refresh_snapshot_from_ctx(&g).await;
        }
        out
    });
    match res {
        Ok(ep) => {
            runtime.reply_ok(
                id,
                json!({
                    "model": ep.model,
                    "provider": ep.kind.as_str(),
                    "capabilities": ep.capabilities
                }),
            );
        }
        Err(e) => runtime.reply_error(id, "invalid_params", &e),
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
    let mode = params
        .get("mode")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    if !MODES.contains(&mode.as_str()) {
        runtime.reply_error(
            id,
            "invalid_params",
            &format!("mode must be one of {}", MODES.join(", ")),
        );
        return;
    }
    let profile = match mode.as_str() {
        "ask" | "plan" | "read-only" => "read-only",
        "autonomous" => "autonomous",
        _ => "supervised",
    };
    let res = runtime.rt.block_on(async {
        let mut g = runtime.ctx.lock().await;
        let out = g.set_permission_profile(profile);
        if out.is_ok() {
            runtime.refresh_snapshot_from_ctx(&g).await;
        }
        out
    });
    if let Err(e) = res {
        runtime.reply_error(id, "invalid_params", &e);
        return;
    }
    if let Ok(mut slot) = runtime.mode.lock() {
        *slot = mode.clone();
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
    let max_iter = flags.max_iterations.unwrap_or(40);
    let response_id = id;

    std::thread::spawn(move || {
        let _reset_guard = BusyResetGuard { st: Arc::clone(&st) };
        let mut seq = 0u32;
        let abort_flag = Arc::clone(&st.abort);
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
                move |req| {
                    seq += 1;
                    let token = format!("approval-{seq}");
                    let (tx, rx) = mpsc::channel();
                    if let Ok(mut slot) = st.approval.lock() {
                        *slot = Some(PendingApproval {
                            token: token.clone(),
                            tx,
                        });
                    }
                    if st.abort.load(Ordering::SeqCst) {
                        if let Ok(mut slot) = st.approval.lock() {
                            *slot = None;
                        }
                        return false;
                    }
                    st.notify(
                        "approval.required",
                        json!({
                            "token": token,
                            "description": req.legacy_prompt(),
                            "tool": req.tool_name,
                            "preview": req.preview,
                            "policyReason": req.policy_reason,
                        }),
                    );
                    loop {
                        if st.abort.load(Ordering::SeqCst) {
                            if let Ok(mut slot) = st.approval.lock() {
                                *slot = None;
                            }
                            return false;
                        }
                        match rx.recv_timeout(Duration::from_millis(100)) {
                            Ok(v) => return v,
                            Err(mpsc::RecvTimeoutError::Timeout) => continue,
                            Err(mpsc::RecvTimeoutError::Disconnected) => return false,
                        }
                    }
                }
            })),
            on_plan: Some(Box::new({
                let st = Arc::clone(&st);
                move |items| {
                    st.notify("plan.updated", json!({ "todos": items }));
                }
            })),
            abort: Some(abort_flag),
            ..TurnHooks::default()
        };

        let mut jsonl = None;
        let outcome = st.rt.block_on(async {
            let mut guard = st.ctx.lock().await;
            let sid = guard.session_id.clone();
            let res = agent::run_loop_with_ctx(
                &mut guard,
                &text,
                sid.as_deref(),
                max_iter,
                false,
                &mut hooks,
                &mut jsonl,
                Some(false),
            )
            .await;
            if let Ok((ref reply, status)) = res {
                if status != "cancelled" {
                    let _ = crate::session_log::append_agent_turn(
                        &guard.workspace,
                        guard.session_id.as_deref(),
                        &guard.endpoint.model,
                        &text,
                        reply,
                    );
                }
            }
            st.refresh_snapshot_from_ctx(&guard).await;
            res
        });

        drop(_reset_guard);

        match outcome {
            Ok((reply, status)) => {
                let aborted = status == "cancelled" || st.abort.load(Ordering::SeqCst);
                st.reply_ok(
                    response_id,
                    json!({
                        "text": reply,
                        "status": if aborted { "cancelled" } else { status },
                        "aborted": aborted,
                    }),
                );
            }
            Err(e) => {
                st.notify("error", json!({ "message": e }));
                st.reply_ok(
                    response_id,
                    json!({ "text": "", "status": "failed", "aborted": false, "error": e }),
                );
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::RPC_PROTOCOL_VERSION;

    #[test]
    fn rpc_protocol_version_matches_ts() {
        assert_eq!(RPC_PROTOCOL_VERSION, 1);
    }
}
