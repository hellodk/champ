//! NDJSON RPC server (`champ --rpc`), compatible with `src/cli/rpc.ts` + runtime parity extensions.

use std::io::{self, BufRead, Write};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

use crate::agent::llm::list_configured_models;
use crate::agent::runtime_lifecycle::{
    ApprovalError, InterfaceKind, LifecycleError, RuntimeLifecycle, TerminalStatus,
};
use crate::agent::{self, llm, AgentRuntimeContext, TurnHooks};
use crate::args::Flags;
use crate::config_cmd::read_providers_document;
use crate::session;

pub const RPC_PROTOCOL_VERSION: u32 = 1;

/// Maximum bytes retained for one NDJSON request line on `champ --rpc` stdin.
/// Excess bytes are drained to the next newline without allocation.
pub const MAX_RPC_LINE_BYTES: usize = 16 * 1024 * 1024;

#[derive(Debug, PartialEq, Eq)]
pub enum BoundedLine {
    Line(String),
    TooLong,
}

/// Read one newline-delimited frame while retaining at most `max` bytes.
/// On overflow, drains the remainder of the frame so subsequent frames stay aligned.
pub fn read_bounded_rpc_line<R: BufRead>(
    reader: &mut R,
    max: usize,
) -> io::Result<Option<BoundedLine>> {
    let mut kept: Vec<u8> = Vec::new();
    let mut overflow = false;
    loop {
        let available = reader.fill_buf()?;
        if available.is_empty() {
            if overflow {
                return Ok(Some(BoundedLine::TooLong));
            }
            if kept.is_empty() {
                return Ok(None);
            }
            return Ok(Some(BoundedLine::Line(decode_line(kept))));
        }
        if let Some(pos) = available.iter().position(|&b| b == b'\n') {
            if !overflow && kept.len().saturating_add(pos) > max {
                overflow = true;
                kept.clear();
            }
            if !overflow {
                kept.extend_from_slice(&available[..pos]);
            }
            reader.consume(pos + 1);
            return Ok(Some(if overflow {
                BoundedLine::TooLong
            } else {
                BoundedLine::Line(decode_line(kept))
            }));
        }
        let len = available.len();
        if !overflow {
            if kept.len().saturating_add(len) > max {
                overflow = true;
                kept.clear();
            } else {
                kept.extend_from_slice(available);
            }
        }
        reader.consume(len);
    }
}

fn decode_line(mut bytes: Vec<u8>) -> String {
    if bytes.last() == Some(&b'\r') {
        bytes.pop();
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

/// Methods exposed by the public TS SDK (`src/sdk/contract.ts` `RPC_METHODS`).
pub const RPC_SDK_METHODS: &[&str] = &[
    "prompt",
    "abort",
    "get_state",
    "get_session",
    "set_model",
    "set_mode",
    "approve_tool",
    "list_tools",
];

/// Additional methods on the Rust `champ --rpc` server (documented extensions).
pub const RPC_EXTENSION_METHODS: &[&str] = &[
    "compact",
    "list_models",
    "list_mcp",
    "list_lsp",
    "load_session",
    "hydrate_transcript",
    "get_capabilities",
    "set_plan_mode",
    "rewind",
    "search_sessions",
    "fork_session",
    "steer",
];

/// Notifications in the public SDK contract.
pub const RPC_SDK_NOTIFICATIONS: &[&str] = &[
    "message.delta",
    "tool.started",
    "tool.completed",
    "tool.failed",
    "usage",
    "error",
    "approval.required",
    "turn.done",
];

/// Rust-only notifications not yet mirrored in `src/cli/rpc.ts`.
pub const RPC_EXTENSION_NOTIFICATIONS: &[&str] = &["plan.updated"];

/// Server `error.code` strings (`reply_error`).
pub const RPC_SERVER_ERROR_CODES: &[&str] = &[
    "invalid_params",
    "unknown_method",
    "busy",
    "no_pending_approval",
    "internal_error",
];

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

#[derive(Clone)]
struct RpcSnapshot {
    model: String,
    provider: String,
    tools: Vec<Value>,
    mcp_servers: Value,
    lsp_servers: Value,
}

struct RpcRuntime {
    rt: tokio::runtime::Handle,
    ctx: Arc<tokio::sync::Mutex<AgentRuntimeContext>>,
    snapshot: Mutex<RpcSnapshot>,
    lifecycle: Arc<RuntimeLifecycle>,
    mode: Mutex<String>,
    pending_steering: Arc<Mutex<Vec<String>>>,
    worker: Mutex<Option<JoinHandle<()>>>,
    writer: Mutex<Box<dyn Write + Send>>,
}

impl RpcRuntime {
    fn write_line(&self, value: Value) {
        let mut out = self.writer.lock().unwrap_or_else(|e| e.into_inner());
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

    #[allow(dead_code)]
    fn reply_champ_error(&self, id: Option<Value>, err: &crate::error::ChampError) {
        self.reply_error(id, err.error_code(), &err.user_message());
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
        let mut snap = self.snapshot.lock().unwrap_or_else(|e| e.into_inner());
        snap.model = g.endpoint.model.clone();
        snap.provider = g.endpoint.kind.as_str().to_string();
        snap.tools = tools;
        snap.mcp_servers = mcp_servers;
        snap.lsp_servers = lsp_servers;
    }

    fn get_capabilities(&self) -> Value {
        json!({
            "protocol": RPC_PROTOCOL_VERSION,
            "capabilitiesVersion": 2,
            "methods": RPC_SDK_METHODS
                .iter()
                .chain(RPC_EXTENSION_METHODS.iter())
                .copied()
                .collect::<Vec<_>>(),
            "notifications": RPC_SDK_NOTIFICATIONS
                .iter()
                .chain(RPC_EXTENSION_NOTIFICATIONS.iter())
                .copied()
                .collect::<Vec<_>>(),
            "features": {
                "planMode": true,
                "rewind": true,
                "sessionSearch": true,
                "sessionFork": true,
                "midTurnSteering": true,
                "usdCostUsage": true,
                "atContextMentions": true,
            }
        })
    }

    fn get_state(&self, workspace: &Path) -> Value {
        let snap = self
            .snapshot
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let mode = self.mode.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let lc = self.lifecycle.snapshot();
        json!({
            "aborting": lc.aborting,
            "busy": lc.busy,
            "protocol": RPC_PROTOCOL_VERSION,
            "capabilitiesVersion": 2,
            "mode": mode,
            "planMode": mode == "plan",
            "provider": snap.provider,
            "model": snap.model,
            "sessionId": lc.session_id,
            "workspace": workspace.display().to_string(),
        })
    }

    fn spawn_worker<F>(&self, f: F)
    where
        F: FnOnce() + Send + 'static,
    {
        let prev = {
            let mut slot = self.worker.lock().unwrap_or_else(|e| e.into_inner());
            slot.take()
        };
        if let Some(handle) = prev {
            let _ = handle.join();
        }
        let handle = std::thread::spawn(f);
        *self.worker.lock().unwrap_or_else(|e| e.into_inner()) = Some(handle);
    }

    fn join_worker(&self) {
        let handle = self.worker.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(h) = handle {
            let _ = h.join();
        }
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
    let stdin = io::stdin();
    run_rpc_with_io(workspace, flags, stdin.lock(), io::stdout())
}

pub fn run_rpc_with_io<R: BufRead, W: Write + Send + 'static>(
    workspace: &Path,
    flags: &Flags,
    reader: R,
    writer: W,
) -> i32 {
    let rt = crate::runtime::shared_handle();
    let initial_ep = agent::resolve_flags_endpoint(flags).unwrap_or_else(|_| llm::LlmEndpoint {
        id: "default".into(),
        name: "default".into(),
        kind: llm::ProviderKind::Ollama,
        base_url: "http://127.0.0.1:11434".into(),
        model: "unknown".into(),
        api_key: None,
        capabilities: llm::detect_capabilities(llm::ProviderKind::Ollama, "unknown", None),
    });
    let profile = match crate::policy_cmd::resolve_permission_profile_for_flags(flags) {
        Ok(profile) => profile,
        Err(error) => {
            eprintln!("champ: {error}");
            return 2;
        }
    };
    let ro = profile.read_only();
    let auto = profile.auto_approve();
    let mut ctx = rt.block_on(AgentRuntimeContext::new(workspace, initial_ep, ro, auto));
    ctx.mode_lock_reason =
        crate::policy_cmd::permission_profile_lock_reason(flags, profile);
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
        rt: rt.clone(),
        ctx: Arc::new(tokio::sync::Mutex::new(ctx)),
        snapshot: Mutex::new(init_snap),
        lifecycle: RuntimeLifecycle::new(InterfaceKind::Rpc, session_id),
        mode: Mutex::new(initial_mode),
        pending_steering: Arc::new(Mutex::new(Vec::new())),
        worker: Mutex::new(None),
        writer: Mutex::new(Box::new(writer)),
    });

    let mut reader = reader;
    loop {
        let frame = match read_bounded_rpc_line(&mut reader, MAX_RPC_LINE_BYTES) {
            Ok(Some(frame)) => frame,
            Ok(None) => break,
            Err(_) => break,
        };
        let line = match frame {
            BoundedLine::Line(line) => line,
            BoundedLine::TooLong => {
                runtime.reply_error(
                    None,
                    "invalid_request",
                    &format!("request line exceeds {MAX_RPC_LINE_BYTES} bytes"),
                );
                continue;
            }
        };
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
            "compact" => handle_compact(Arc::clone(&runtime), id),
            "list_models" => {
                runtime.reply_ok(id, json!({ "models": list_configured_models() }));
            }
            "list_mcp" => {
                let servers = runtime
                    .snapshot
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .mcp_servers
                    .clone();
                runtime.reply_ok(id, json!({ "servers": servers }));
            }
            "list_lsp" => {
                let servers = runtime
                    .snapshot
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .lsp_servers
                    .clone();
                runtime.reply_ok(id, json!({ "servers": servers }));
            }
            "load_session" => handle_load_session(workspace, Arc::clone(&runtime), id, &params),
            "hydrate_transcript" => handle_hydrate_transcript(Arc::clone(&runtime), id, &params),
            "get_capabilities" => runtime.reply_ok(id, runtime.get_capabilities()),
            "set_plan_mode" => handle_set_plan_mode(Arc::clone(&runtime), id, &params),
            "rewind" => handle_rewind(workspace, Arc::clone(&runtime), id, &params),
            "search_sessions" => handle_search_sessions(workspace, Arc::clone(&runtime), id, &params),
            "fork_session" => handle_fork_session(workspace, Arc::clone(&runtime), id, &params),
            "steer" => handle_steer(Arc::clone(&runtime), id, &params),
            "list_tools" => {
                let tools = runtime
                    .snapshot
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .tools
                    .clone();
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

    runtime.lifecycle.close();
    runtime.join_worker();
    rt.block_on(async {
        runtime.ctx.lock().await.shutdown().await;
    });
    0
}

fn handle_abort(runtime: Arc<RpcRuntime>, id: Option<Value>) {
    let was_busy = runtime.lifecycle.cancel();
    runtime.reply_ok(id, json!({ "aborted": was_busy }));
}

fn handle_compact(runtime: Arc<RpcRuntime>, id: Option<Value>) {
    let turn = match runtime.lifecycle.begin_turn() {
        Ok(guard) => guard,
        Err(LifecycleError::Busy) => {
            runtime.reply_error(id, "busy", "cannot compact while a prompt is running");
            return;
        }
        Err(LifecycleError::Closed) => {
            runtime.reply_error(id, "closed", "RPC runtime is closed");
            return;
        }
    };

    let st = Arc::clone(&runtime);
    let runner = Arc::clone(&runtime);
    runner.spawn_worker(move || {
        let report = st.rt.block_on(async {
            let mut g = st.ctx.lock().await;
            let rep = g.compact(true).await;
            st.refresh_snapshot_from_ctx(&g).await;
            rep
        });
        let _ = turn.finish(TerminalStatus::Completed);
        st.reply_ok(
            id,
            json!({
                "compacted": report.compacted,
                "droppedCount": report.dropped_count,
                "tokensBefore": report.tokens_before,
                "tokensAfter": report.tokens_after,
                "summary": report.summary
            }),
        );
    });
}

fn llm_message_content(message: &Value) -> Option<String> {
    let content = message.get("content")?;
    if let Some(text) = content.as_str() {
        return Some(text.to_string());
    }
    let blocks = content.as_array()?;
    let mut parts = Vec::new();
    for block in blocks {
        if block.get("type").and_then(|t| t.as_str()) == Some("text") {
            if let Some(text) = block.get("text").and_then(|t| t.as_str()) {
                parts.push(text);
            }
        }
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join(""))
    }
}

/// User/assistant rows for extension MR-2 history hydration (`get_session.transcript`).
fn clear_agent_session_shell(ctx: &mut AgentRuntimeContext, session_id: &str) {
    ctx.session_id = Some(session_id.to_string());
    ctx.messages = vec![json!({
        "role": "system",
        "content": ctx.system_prompt
    })];
    ctx.plan_items.clear();
    ctx.pending_edits.clear();
    ctx.files_read.clear();
    ctx.last_file_checkpoint_id = None;
    ctx.last_turn_edited_paths.clear();
    ctx.allowed_tools = None;
    ctx.pending_approvals.clear();
}

fn apply_transcript_rows(ctx: &mut AgentRuntimeContext, transcript: &[Value]) {
    let sid = ctx
        .session_id
        .as_deref()
        .filter(|s| !s.is_empty())
        .unwrap_or("session")
        .to_string();
    clear_agent_session_shell(ctx, &sid);
    for row in transcript {
        let role = row.get("role").and_then(|r| r.as_str()).unwrap_or("");
        let content = row
            .get("content")
            .and_then(|c| c.as_str())
            .unwrap_or("")
            .trim();
        if (role == "user" || role == "assistant") && !content.is_empty() {
            ctx.messages
                .push(json!({ "role": role, "content": content }));
        }
    }
}

fn handle_load_session(
    workspace: &Path,
    runtime: Arc<RpcRuntime>,
    id: Option<Value>,
    params: &Value,
) {
    let Some(session_id) = params
        .get("sessionId")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
    else {
        runtime.reply_error(id, "invalid_params", "load_session requires sessionId");
        return;
    };
    if !session::is_valid_session_id(session_id) {
        runtime.reply_error(id, "invalid_params", "invalid sessionId");
        return;
    }
    if runtime.lifecycle.is_busy() {
        runtime.reply_error(id, "busy", "cannot load session while a prompt is running");
        return;
    }

    let st = Arc::clone(&runtime);
    let outcome = st.rt.block_on(async {
        let mut guard = st.ctx.lock().await;
        let jsonl = session::sessions_dir(workspace).join(format!("{session_id}.jsonl"));
        let from_disk = if jsonl.exists() {
            match guard.load_session(session_id) {
                Ok(_) => true,
                Err(_) => {
                    clear_agent_session_shell(&mut guard, session_id);
                    false
                }
            }
        } else {
            clear_agent_session_shell(&mut guard, session_id);
            false
        };
        let message_count = guard.messages.len().saturating_sub(1);
        st.lifecycle.set_session_id(Some(session_id.to_string()));
        (from_disk, message_count)
    });

    let (from_disk, message_count) = outcome;
    runtime.reply_ok(
        id,
        json!({
            "sessionId": session_id,
            "messageCount": message_count,
            "fromDisk": from_disk,
        }),
    );
}

fn handle_hydrate_transcript(runtime: Arc<RpcRuntime>, id: Option<Value>, params: &Value) {
    let transcript = params
        .get("transcript")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let session_id = params.get("sessionId").and_then(|v| v.as_str());
    if let Some(sid) = session_id {
        if !session::is_valid_session_id(sid) {
            runtime.reply_error(id, "invalid_params", "invalid sessionId");
            return;
        }
    }
    if runtime.lifecycle.is_busy() {
        runtime.reply_error(
            id,
            "busy",
            "cannot hydrate transcript while a prompt is running",
        );
        return;
    }

    let st = Arc::clone(&runtime);
    let message_count = st.rt.block_on(async {
        let mut guard = st.ctx.lock().await;
        if let Some(sid) = session_id {
            guard.session_id = Some(sid.to_string());
            st.lifecycle.set_session_id(Some(sid.to_string()));
        }
        apply_transcript_rows(&mut guard, &transcript);
        guard.messages.len().saturating_sub(1)
    });

    let effective_id = session_id
        .map(str::to_string)
        .or_else(|| runtime.lifecycle.session_id())
        .unwrap_or_default();

    runtime.reply_ok(
        id,
        json!({
            "sessionId": effective_id,
            "messageCount": message_count,
        }),
    );
}

fn session_transcript_for_rpc(messages: &[Value], max_rows: usize) -> Vec<Value> {
    let mut rows = Vec::new();
    for message in messages {
        let role = message.get("role").and_then(|r| r.as_str()).unwrap_or("");
        if role != "user" && role != "assistant" {
            continue;
        }
        let Some(content) = llm_message_content(message) else {
            continue;
        };
        let trimmed = content.trim();
        if trimmed.is_empty() {
            continue;
        }
        rows.push(json!({ "role": role, "content": trimmed }));
    }
    if rows.len() > max_rows {
        rows.drain(0..rows.len() - max_rows);
    }
    rows
}

fn handle_get_session(workspace: &Path, runtime: Arc<RpcRuntime>, id: Option<Value>) {
    let session_id = runtime.lifecycle.session_id().unwrap_or_default();
    if session_id.is_empty() {
        runtime.reply_ok(
            id,
            json!({ "sessionId": Value::Null, "messages": 0, "checkpoints": 0, "transcript": [] }),
        );
        return;
    }
    let transcript = runtime.rt.block_on(async {
        let guard = runtime.ctx.lock().await;
        session_transcript_for_rpc(&guard.messages, 200)
    });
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
                        "transcript": transcript,
                    }),
                );
            } else {
                runtime.reply_ok(
                    id,
                    json!({
                        "sessionId": session_id,
                        "messages": 0,
                        "checkpoints": 0,
                        "transcript": transcript,
                    }),
                );
            }
        }
        Err(e) => runtime.reply_error(id, "internal_error", &e),
    }
}

fn is_known_provider_kind(raw: &str) -> bool {
    matches!(
        raw.trim().to_ascii_lowercase().as_str(),
        "anthropic"
            | "claude"
            | "gemini"
            | "google"
            | "openai"
            | "ollama"
            | "vllm"
            | "llamacpp"
            | "llama.cpp"
            | "openai-compatible"
    )
}

fn find_registry_endpoint_id(endpoints: &[Value], key: &str) -> Option<String> {
    if let Some(ep) = endpoints
        .iter()
        .find(|e| e.get("id").and_then(|v| v.as_str()) == Some(key))
    {
        return ep.get("id").and_then(|v| v.as_str()).map(|s| s.to_string());
    }
    if let Some(ep) = endpoints.iter().find(|e| {
        e.get("name")
            .and_then(|v| v.as_str())
            .is_some_and(|n| n.eq_ignore_ascii_case(key))
    }) {
        return ep.get("id").and_then(|v| v.as_str()).map(|s| s.to_string());
    }
    None
}

fn strip_prefix_if_matches<'a>(model: &'a str, prefix: &str) -> &'a str {
    if let Some((left, right)) = model.split_once('/') {
        if left.trim().eq_ignore_ascii_case(prefix.trim()) && !right.trim().is_empty() {
            return right.trim();
        }
    }
    model
}

/// Resolve an RPC `set_model` request supporting `endpoint_id`/`endpointId`, `provider`,
/// and `org/model` identifiers against the loaded `ProviderRegistry`.
pub fn resolve_model_switch(
    current: &llm::LlmEndpoint,
    model: &str,
    provider: Option<&str>,
    endpoint_id: Option<&str>,
) -> Result<llm::LlmEndpoint, String> {
    let model = model.trim();
    if model.is_empty() {
        return Err("set_model requires a model".into());
    }
    let reg = read_providers_document().unwrap_or_else(|_| json!({}));
    let endpoints = reg
        .get("endpoints")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let configured = list_configured_models();

    if let Some(eid) = endpoint_id.map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(matched_id) = find_registry_endpoint_id(&endpoints, eid) {
            let has_exact_model = configured
                .iter()
                .any(|m| m.endpoint_id == matched_id && m.model == model);
            let eff_model = if has_exact_model {
                model
            } else {
                strip_prefix_if_matches(model, &matched_id)
            };
            return llm::resolve_endpoint_with_overrides(
                Some(&matched_id),
                Some(eff_model),
                None,
                None,
            );
        }
        if eid == current.id || eid.eq_ignore_ascii_case(&current.name) {
            let eff_model = strip_prefix_if_matches(model, eid);
            let mut updated = current.clone();
            updated.model = eff_model.to_string();
            updated.capabilities = llm::detect_capabilities(updated.kind, eff_model, None);
            return Ok(updated);
        }
        return Err(format!("unknown endpoint_id: {eid}"));
    }

    if let Some(prov) = provider.map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(matched_id) = find_registry_endpoint_id(&endpoints, prov) {
            let has_exact_model = configured
                .iter()
                .any(|m| m.endpoint_id == matched_id && m.model == model);
            let eff_model = if has_exact_model {
                model
            } else {
                strip_prefix_if_matches(model, &matched_id)
            };
            return llm::resolve_endpoint_with_overrides(
                Some(&matched_id),
                Some(eff_model),
                None,
                None,
            );
        }

        let parsed_kind = llm::ProviderKind::parse(prov);
        if let Some(found) = configured.iter().find(|m| {
            (m.provider.eq_ignore_ascii_case(prov) || m.provider == parsed_kind.as_str())
                && m.model == model
        }) {
            return llm::resolve_endpoint_with_overrides(
                Some(&found.endpoint_id),
                Some(&found.model),
                None,
                None,
            );
        }
        let eff_model = if is_known_provider_kind(prov) {
            strip_prefix_if_matches(model, prov)
        } else {
            model
        };
        if eff_model != model {
            if let Some(found) = configured.iter().find(|m| {
                (m.provider.eq_ignore_ascii_case(prov) || m.provider == parsed_kind.as_str())
                    && m.model == eff_model
            }) {
                return llm::resolve_endpoint_with_overrides(
                    Some(&found.endpoint_id),
                    Some(&found.model),
                    None,
                    None,
                );
            }
        }
        if is_known_provider_kind(prov) {
            return llm::resolve_endpoint_with_overrides(Some(prov), Some(eff_model), None, None);
        }
        if prov == current.id
            || prov.eq_ignore_ascii_case(&current.name)
            || prov.eq_ignore_ascii_case(current.kind.as_str())
        {
            let mut updated = current.clone();
            updated.model = eff_model.to_string();
            updated.capabilities = llm::detect_capabilities(updated.kind, eff_model, None);
            return Ok(updated);
        }
        return Err(format!("unknown provider or endpoint: {prov}"));
    }

    if let Some((left, right)) = model.split_once('/') {
        let left_t = left.trim();
        let right_t = right.trim();
        if !left_t.is_empty() && !right_t.is_empty() {
            if let Some(matched_id) = find_registry_endpoint_id(&endpoints, left_t) {
                return llm::resolve_endpoint_with_overrides(
                    Some(&matched_id),
                    Some(right_t),
                    None,
                    None,
                );
            }
            if is_known_provider_kind(left_t) {
                return llm::resolve_endpoint_with_overrides(
                    Some(left_t),
                    Some(right_t),
                    None,
                    None,
                );
            }
        }
    }

    if let Some(found) = configured.iter().find(|m| m.model == model) {
        return llm::resolve_endpoint_with_overrides(
            Some(&found.endpoint_id),
            Some(&found.model),
            None,
            None,
        );
    }

    let mut updated = current.clone();
    updated.model = model.to_string();
    updated.capabilities = llm::detect_capabilities(updated.kind, model, None);
    Ok(updated)
}

fn handle_set_model(runtime: Arc<RpcRuntime>, id: Option<Value>, params: &Value) {
    if runtime.lifecycle.is_busy() {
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
    let endpoint_id_opt = match params
        .get("endpointId")
        .or_else(|| params.get("endpoint_id"))
    {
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
            runtime.reply_error(id, "invalid_params", "endpointId must be a string");
            return;
        }
    };
    let res = runtime.rt.block_on(async {
        let mut g = runtime.ctx.lock().await;
        let next = resolve_model_switch(
            &g.endpoint,
            &model,
            provider_opt.as_deref(),
            endpoint_id_opt.as_deref(),
        )?;
        g.endpoint = next.clone();
        crate::audit_log::record_tool(
            &g.workspace,
            "model_switch",
            "ALLOW",
            "ok",
            Some(&format!("{}/{}", next.kind.as_str(), next.model)),
        );
        runtime.refresh_snapshot_from_ctx(&g).await;
        Ok::<_, String>(next)
    });
    match res {
        Ok(ep) => {
            runtime.reply_ok(
                id,
                json!({
                    "endpointId": ep.id,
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
    if runtime.lifecycle.is_busy() {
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
    *runtime.mode.lock().unwrap_or_else(|e| e.into_inner()) = mode.clone();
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
    let token = match params.get("token").and_then(|v| v.as_str()) {
        Some(t) if !t.trim().is_empty() => Some(t),
        _ => {
            runtime.reply_error(id, "invalid_params", "approve_tool requires token");
            return;
        }
    };
    match runtime.lifecycle.resolve_approval(token, approved) {
        Ok(_) => runtime.reply_ok(id, json!({ "approved": approved })),
        Err(ApprovalError::NoPendingApproval) => {
            runtime.reply_error(id, "no_pending_approval", "no approval is pending");
        }
        Err(ApprovalError::TokenMismatch { .. }) => {
            runtime.reply_error(id, "no_pending_approval", "approval token does not match");
        }
        Err(ApprovalError::Closed) => {
            runtime.reply_error(id, "closed", "RPC runtime is closed");
        }
    }
}

fn handle_prompt(flags: &Flags, runtime: Arc<RpcRuntime>, id: Option<Value>, params: &Value) {
    if runtime.lifecycle.is_busy() {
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
    let turn = match runtime.lifecycle.begin_turn() {
        Ok(guard) => guard,
        Err(LifecycleError::Busy) => {
            runtime.reply_error(id, "busy", "a prompt is already running");
            return;
        }
        Err(LifecycleError::Closed) => {
            runtime.reply_error(id, "closed", "RPC runtime is closed");
            return;
        }
    };

    let st = Arc::clone(&runtime);
    let runner = Arc::clone(&runtime);
    let max_iter = flags.max_iterations.unwrap_or(40);
    let response_id = id;

    runner.spawn_worker(move || {
        let abort_flag = turn.abort_flag();
        let cancel_handle = turn.cancel_handle();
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
                    let Ok(ticket) = st.lifecycle.register_approval(Some(&req.tool_name)) else {
                        return false;
                    };
                    if st.lifecycle.is_cancelled() {
                        return false;
                    }
                    st.notify(
                        "approval.required",
                        json!({
                            "token": ticket.token,
                            "description": req.legacy_prompt(),
                            "tool": req.tool_name,
                            "preview": req.preview,
                            "policyReason": req.policy_reason,
                        }),
                    );
                    ticket.wait_blocking(&st.lifecycle, Duration::from_millis(100))
                }
            })),
            on_plan: Some(Box::new({
                let st = Arc::clone(&st);
                move |items| {
                    st.notify("plan.updated", json!({ "todos": items }));
                }
            })),
            take_steering_messages: Some(Box::new({
                let q = Arc::clone(&st.pending_steering);
                move || {
                    let mut guard = q.lock().unwrap_or_else(|e| e.into_inner());
                    std::mem::take(&mut *guard)
                }
            })),
            abort: Some(abort_flag),
            cancel: Some(cancel_handle),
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
                if status != "cancelled" && !st.lifecycle.is_cancelled() {
                    let _ = crate::session_log::append_agent_turn(
                        &guard.workspace,
                        guard.session_id.as_deref(),
                        &guard.endpoint.model,
                        &text,
                        reply,
                    );
                }
            }
            if let Some(ref u) = guard.last_usage {
                st.notify(
                    "usage",
                    json!({
                        "promptTokens": u.prompt_tokens,
                        "completionTokens": u.completion_tokens,
                        "totalTokens": u.total_tokens,
                        "cacheReadTokens": u.cache_read_tokens,
                        "cacheCreationTokens": u.cache_creation_tokens,
                        "estimatedCostUsd": u.estimated_cost_usd,
                        "cumulativeCostUsd": guard.cumulative_usage.estimated_cost_usd,
                    }),
                );
            }
            st.refresh_snapshot_from_ctx(&guard).await;
            res
        });

        let was_aborted = turn.is_cancelled();
        match outcome {
            Ok((reply, status)) => {
                let terminal = TerminalStatus::from_loop_status(status, was_aborted);
                let effective = turn.finish(terminal);
                let aborted = effective == TerminalStatus::Cancelled || was_aborted;
                st.reply_ok(
                    response_id,
                    json!({
                        "text": reply,
                        "status": if aborted { effective.as_str() } else { status },
                        "aborted": aborted,
                    }),
                );
            }
            Err(e) => {
                let terminal = if was_aborted {
                    TerminalStatus::Cancelled
                } else {
                    TerminalStatus::Failed
                };
                let _ = turn.finish(terminal);
                st.notify("error", json!({ "message": e }));
                notify_turn_done(&st, response_id.as_ref(), "failed", Some(e.as_str()));
                st.reply_ok(
                    response_id,
                    json!({ "text": "", "status": "failed", "aborted": was_aborted, "error": e }),
                );
            }
        }
    });
}

fn turn_done_params(id: Option<&Value>, status: &str, error: Option<&str>) -> Value {
    let mut params = json!({ "status": status });
    if let Some(id) = id {
        params["id"] = id.clone();
    }
    if let Some(message) = error {
        params["error"] = json!(message);
    }
    params
}

/// Terminal failure notification (`src/cli/rpc.ts` parity on thrown/internal errors).
fn notify_turn_done(st: &RpcRuntime, id: Option<&Value>, status: &str, error: Option<&str>) {
    st.notify("turn.done", turn_done_params(id, status, error));
}

fn handle_set_plan_mode(runtime: Arc<RpcRuntime>, id: Option<Value>, params: &Value) {
    let enabled = params
        .get("enabled")
        .and_then(|v| v.as_bool())
        .unwrap_or(true);
    let target_mode = if enabled {
        "plan"
    } else {
        params
            .get("exitMode")
            .and_then(|v| v.as_str())
            .filter(|m| MODES.contains(m) && *m != "plan")
            .unwrap_or("supervised")
    };
    handle_set_mode(runtime, id, &json!({ "mode": target_mode }));
}

fn handle_rewind(workspace: &Path, runtime: Arc<RpcRuntime>, id: Option<Value>, params: &Value) {
    if runtime.lifecycle.is_busy() {
        runtime.reply_error(id, "busy", "cannot rewind while a prompt is running");
        return;
    }
    let cp_id = params.get("checkpointId").and_then(|v| v.as_str());
    let turns = params
        .get("turns")
        .and_then(|v| v.as_u64())
        .map(|n| n as usize);
    let sid = runtime
        .lifecycle
        .session_id()
        .unwrap_or_else(|| "default".to_string());

    let restored = match crate::session_log::restore_file_checkpoint(workspace, &sid, cp_id) {
        Ok(paths) => paths,
        Err(e) => {
            runtime.reply_error(id, "invalid_params", &e);
            return;
        }
    };
    if let Some(keep_turns) = turns {
        let _ = crate::session_log::truncate_session_to_turn_count(workspace, &sid, keep_turns);
    }
    runtime.rt.block_on(async {
        let mut g = runtime.ctx.lock().await;
        if let Some(keep_turns) = turns {
            let mut seen_users = 0usize;
            let mut cut = g.messages.len();
            for (idx, msg) in g.messages.iter().enumerate() {
                if msg.get("role").and_then(|r| r.as_str()) == Some("user") {
                    if seen_users == keep_turns {
                        cut = idx;
                        break;
                    }
                    seen_users += 1;
                }
            }
            g.messages.truncate(cut);
        }
    });
    runtime.reply_ok(
        id,
        json!({
            "sessionId": sid,
            "restoredFiles": restored,
        }),
    );
}

fn handle_search_sessions(
    workspace: &Path,
    runtime: Arc<RpcRuntime>,
    id: Option<Value>,
    params: &Value,
) {
    let query = params
        .get("query")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    let limit = params
        .get("limit")
        .and_then(|v| v.as_u64())
        .map(|n| (n as usize).clamp(1, 100))
        .unwrap_or(20);
    match session::list_sessions(workspace) {
        Ok(sessions) => {
            let matches: Vec<Value> = sessions
                .into_iter()
                .filter(|s| {
                    if query.is_empty() {
                        return true;
                    }
                    if s.id.to_ascii_lowercase().contains(&query)
                        || s.model
                            .as_deref()
                            .unwrap_or("")
                            .to_ascii_lowercase()
                            .contains(&query)
                    {
                        return true;
                    }
                    let path = session::sessions_dir(workspace).join(format!("{}.jsonl", s.id));
                    std::fs::read_to_string(path)
                        .ok()
                        .is_some_and(|raw| raw.to_ascii_lowercase().contains(&query))
                })
                .take(limit)
                .map(|s| {
                    json!({
                        "sessionId": s.id,
                        "messages": s.messages,
                        "checkpoints": s.checkpoints,
                        "lastActivityAt": s.last_activity_at,
                        "model": s.model,
                    })
                })
                .collect();
            runtime.reply_ok(id, json!({ "sessions": matches }));
        }
        Err(e) => runtime.reply_error(id, "internal_error", &e),
    }
}

fn handle_fork_session(
    workspace: &Path,
    runtime: Arc<RpcRuntime>,
    id: Option<Value>,
    params: &Value,
) {
    if runtime.lifecycle.is_busy() {
        runtime.reply_error(id, "busy", "cannot fork session while a prompt is running");
        return;
    }
    let source_id = params
        .get("sessionId")
        .and_then(|v| v.as_str())
        .map(str::to_string)
        .or_else(|| runtime.lifecycle.session_id())
        .unwrap_or_default();
    let new_id = params
        .get("newSessionId")
        .and_then(|v| v.as_str())
        .map(str::to_string)
        .unwrap_or_else(default_session_id);
    if !session::is_valid_session_id(&new_id) {
        runtime.reply_error(id, "invalid_params", "invalid newSessionId");
        return;
    }

    let dir = session::sessions_dir(workspace);
    let _ = std::fs::create_dir_all(&dir);
    let src_path = dir.join(format!("{source_id}.jsonl"));
    let dst_path = dir.join(format!("{new_id}.jsonl"));
    if !source_id.is_empty() && src_path.is_file() {
        if let Err(e) = std::fs::copy(&src_path, &dst_path) {
            runtime.reply_error(id, "internal_error", &format!("failed to copy session: {e}"));
            return;
        }
    }
    let msg_count = runtime.rt.block_on(async {
        let mut g = runtime.ctx.lock().await;
        g.session_id = Some(new_id.clone());
        runtime.lifecycle.set_session_id(Some(new_id.clone()));
        g.messages.len().saturating_sub(1)
    });
    runtime.reply_ok(
        id,
        json!({
            "sourceSessionId": source_id,
            "sessionId": new_id,
            "messageCount": msg_count,
        }),
    );
}

fn handle_steer(runtime: Arc<RpcRuntime>, id: Option<Value>, params: &Value) {
    let text = params
        .get("text")
        .or_else(|| params.get("message"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    if text.is_empty() {
        runtime.reply_error(id, "invalid_params", "steer requires non-empty text");
        return;
    }
    let queued = {
        let mut q = runtime
            .pending_steering
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        q.push(text);
        q.len()
    };
    runtime.reply_ok(id, json!({ "queued": queued }));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rpc_protocol_version_matches_ts() {
        assert_eq!(RPC_PROTOCOL_VERSION, 1);
    }

    #[test]
    fn turn_done_params_match_ts_terminal_failure_shape() {
        let params = turn_done_params(Some(&json!(7)), "failed", Some("boom"));
        assert_eq!(params["id"], json!(7));
        assert_eq!(params["status"], "failed");
        assert_eq!(params["error"], "boom");
    }

    #[test]
    fn rpc_recovers_cleanly_from_poisoned_mutexes() {
        let ws = std::env::temp_dir().join(format!("champ-rpc-poison-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&ws);
        std::fs::create_dir_all(&ws).unwrap();

        let rt = crate::runtime::shared_handle();
        let ep = llm::LlmEndpoint {
            id: "test".into(),
            name: "test".into(),
            kind: llm::ProviderKind::Ollama,
            base_url: "http://127.0.0.1:11434".into(),
            model: "llama3.2".into(),
            api_key: None,
            capabilities: llm::detect_capabilities(llm::ProviderKind::Ollama, "llama3.2", None),
        };
        let ctx = rt.block_on(AgentRuntimeContext::new(&ws, ep, false, false));
        let lifecycle = RuntimeLifecycle::new(InterfaceKind::Rpc, Some("s-poison".into()));
        let active_turn = lifecycle.begin_turn().unwrap();
        let _ = lifecycle.cancel();
        let runtime = Arc::new(RpcRuntime {
            rt: rt.clone(),
            ctx: Arc::new(tokio::sync::Mutex::new(ctx)),
            snapshot: Mutex::new(RpcSnapshot {
                model: "llama3.2".into(),
                provider: "ollama".into(),
                tools: Vec::new(),
                mcp_servers: json!([]),
                lsp_servers: json!([]),
            }),
            lifecycle: Arc::clone(&lifecycle),
            mode: Mutex::new("agent".into()),
            pending_steering: Arc::new(Mutex::new(Vec::new())),
            worker: Mutex::new(None),
            writer: Mutex::new(Box::new(Vec::<u8>::new())),
        });

        let r2 = Arc::clone(&runtime);
        let _ = std::thread::spawn(move || {
            let _g = r2.snapshot.lock().unwrap();
            panic!("poison snapshot");
        })
        .join();
        let r3 = Arc::clone(&runtime);
        let _ = std::thread::spawn(move || {
            let _g = r3.mode.lock().unwrap();
            panic!("poison mode");
        })
        .join();
        let r5 = Arc::clone(&runtime);
        let _ = std::thread::spawn(move || {
            let _g = r5.writer.lock().unwrap();
            panic!("poison writer");
        })
        .join();

        assert!(runtime.snapshot.is_poisoned());
        assert!(runtime.mode.is_poisoned());
        assert!(runtime.writer.is_poisoned());

        drop(active_turn);
        assert!(!runtime.lifecycle.is_busy());
        assert!(!runtime.lifecycle.is_cancelled());

        let state = runtime.get_state(&ws);
        assert_eq!(state["busy"], false);
        assert_eq!(state["aborting"], false);
        assert_eq!(state["model"], "llama3.2");

        handle_abort(Arc::clone(&runtime), Some(json!(1)));
        handle_set_mode(
            Arc::clone(&runtime),
            Some(json!(2)),
            &json!({"mode": "autonomous"}),
        );
        handle_approve_tool(
            Arc::clone(&runtime),
            Some(json!(3)),
            &json!({"approved": true}),
        );

        let _ = std::fs::remove_dir_all(&ws);
    }

    #[test]
    fn session_transcript_for_rpc_keeps_user_and_assistant_only() {
        let messages = vec![
            json!({"role":"system","content":"hidden"}),
            json!({"role":"user","content":" hello "}),
            json!({"role":"tool","content":"x"}),
            json!({"role":"assistant","content":" world "}),
        ];
        let rows = session_transcript_for_rpc(&messages, 10);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0]["role"], "user");
        assert_eq!(rows[0]["content"], "hello");
        assert_eq!(rows[1]["role"], "assistant");
        assert_eq!(rows[1]["content"], "world");
    }

    #[test]
    fn rpc_lifecycle_contract_approve_deny_cancel_and_close() {
        let ws = std::env::temp_dir().join(format!("champ-rpc-lc-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&ws);
        std::fs::create_dir_all(&ws).unwrap();

        let rt = crate::runtime::shared_handle();
        let ep = llm::LlmEndpoint {
            id: "test".into(),
            name: "test".into(),
            kind: llm::ProviderKind::Ollama,
            base_url: "http://127.0.0.1:11434".into(),
            model: "llama3.2".into(),
            api_key: None,
            capabilities: llm::detect_capabilities(llm::ProviderKind::Ollama, "llama3.2", None),
        };
        let ctx = rt.block_on(AgentRuntimeContext::new(&ws, ep, false, false));
        let runtime = Arc::new(RpcRuntime {
            rt: rt.clone(),
            ctx: Arc::new(tokio::sync::Mutex::new(ctx)),
            snapshot: Mutex::new(RpcSnapshot {
                model: "llama3.2".into(),
                provider: "ollama".into(),
                tools: Vec::new(),
                mcp_servers: json!([]),
                lsp_servers: json!([]),
            }),
            lifecycle: RuntimeLifecycle::new(InterfaceKind::Rpc, Some("rpc-contract".into())),
            mode: Mutex::new("agent".into()),
            pending_steering: Arc::new(Mutex::new(Vec::new())),
            worker: Mutex::new(None),
            writer: Mutex::new(Box::new(Vec::<u8>::new())),
        });

        // Approve flow with token validation
        let turn = runtime.lifecycle.begin_turn().unwrap();
        let ticket = runtime
            .lifecycle
            .register_approval(Some("edit_file"))
            .unwrap();
        let tok = ticket.token.clone();
        handle_approve_tool(
            Arc::clone(&runtime),
            Some(json!(1)),
            &json!({ "approved": true, "token": "bad-token" }),
        );
        assert!(runtime.lifecycle.has_pending_approval());
        handle_approve_tool(
            Arc::clone(&runtime),
            Some(json!(2)),
            &json!({ "approved": true, "token": tok }),
        );
        assert!(ticket.wait_blocking(&runtime.lifecycle, Duration::from_millis(5)));
        assert_eq!(
            turn.finish(TerminalStatus::Completed),
            TerminalStatus::Completed
        );
        assert!(!runtime.lifecycle.is_busy());
        assert!(!runtime.lifecycle.has_pending_approval());

        // Deny flow
        let turn = runtime.lifecycle.begin_turn().unwrap();
        let ticket = runtime
            .lifecycle
            .register_approval(Some("run_terminal_cmd"))
            .unwrap();
        handle_approve_tool(
            Arc::clone(&runtime),
            Some(json!(3)),
            &json!({ "approved": false, "token": ticket.token }),
        );
        assert!(!ticket.wait_blocking(&runtime.lifecycle, Duration::from_millis(5)));
        assert_eq!(
            turn.finish(TerminalStatus::Completed),
            TerminalStatus::Completed
        );

        // Cancel flow via handle_abort cleans up pending approval and resets busy on turn finish
        let turn = runtime.lifecycle.begin_turn().unwrap();
        let ticket = runtime
            .lifecycle
            .register_approval(Some("write_file"))
            .unwrap();
        handle_abort(Arc::clone(&runtime), Some(json!(4)));
        assert!(turn.is_cancelled());
        assert!(!runtime.lifecycle.has_pending_approval());
        assert!(!ticket.wait_blocking(&runtime.lifecycle, Duration::from_millis(5)));
        assert_eq!(
            turn.finish(TerminalStatus::Completed),
            TerminalStatus::Cancelled
        );
        assert_eq!(runtime.get_state(&ws)["busy"], false);
        assert_eq!(runtime.get_state(&ws)["aborting"], false);

        // Close flow transitions to Closed and denies any pending approval
        let turn = runtime.lifecycle.begin_turn().unwrap();
        let ticket = runtime
            .lifecycle
            .register_approval(Some("write_file"))
            .unwrap();
        runtime.lifecycle.close();
        assert!(runtime.lifecycle.is_closed());
        assert!(!runtime.lifecycle.is_busy());
        assert!(!runtime.lifecycle.has_pending_approval());
        assert!(!ticket.wait_blocking(&runtime.lifecycle, Duration::from_millis(5)));
        assert_eq!(
            turn.finish(TerminalStatus::Completed),
            TerminalStatus::Closed
        );
        assert_eq!(
            runtime.lifecycle.last_terminal_status(),
            Some(TerminalStatus::Closed)
        );

        let _ = std::fs::remove_dir_all(&ws);
    }

    struct SharedBuf(Arc<Mutex<Vec<u8>>>);

    impl std::io::Write for SharedBuf {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    fn test_approval_runtime(ws: &std::path::Path) -> (Arc<RpcRuntime>, Arc<Mutex<Vec<u8>>>) {
        let buf = Arc::new(Mutex::new(Vec::<u8>::new()));
        let rt = crate::runtime::shared_handle();
        let ep = llm::LlmEndpoint {
            id: "test".into(),
            name: "test".into(),
            kind: llm::ProviderKind::Ollama,
            base_url: "http://127.0.0.1:11434".into(),
            model: "llama3.2".into(),
            api_key: None,
            capabilities: llm::detect_capabilities(llm::ProviderKind::Ollama, "llama3.2", None),
        };
        let ctx = rt.block_on(AgentRuntimeContext::new(ws, ep, false, false));
        (
            Arc::new(RpcRuntime {
                rt,
                ctx: Arc::new(tokio::sync::Mutex::new(ctx)),
                snapshot: Mutex::new(RpcSnapshot {
                    model: "llama3.2".into(),
                    provider: "ollama".into(),
                    tools: Vec::new(),
                    mcp_servers: json!([]),
                    lsp_servers: json!([]),
                }),
                lifecycle: RuntimeLifecycle::new(InterfaceKind::Rpc, Some("rpc-tokens".into())),
                mode: Mutex::new("agent".into()),
                pending_steering: Arc::new(Mutex::new(Vec::new())),
                worker: Mutex::new(None),
                writer: Mutex::new(Box::new(SharedBuf(Arc::clone(&buf)))),
            }),
            buf,
        )
    }

    #[test]
    fn approve_tool_rejects_missing_empty_and_duplicate_tokens() {
        let ws = std::env::temp_dir().join(format!("champ-rpc-tokens-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&ws);
        std::fs::create_dir_all(&ws).unwrap();
        let (runtime, buf) = test_approval_runtime(&ws);

        let _turn = runtime.lifecycle.begin_turn().unwrap();
        let ticket = runtime
            .lifecycle
            .register_approval(Some("edit_file"))
            .unwrap();
        let token = ticket.token.clone();

        handle_approve_tool(
            Arc::clone(&runtime),
            Some(json!(1)),
            &json!({"approved": true}),
        );
        assert_eq!(
            String::from_utf8(buf.lock().unwrap().clone()).unwrap(),
            "{\"error\":{\"code\":\"invalid_params\",\"message\":\"approve_tool requires token\"},\"id\":1,\"ok\":false}\n"
        );
        assert!(runtime.lifecycle.has_pending_approval());

        handle_approve_tool(
            Arc::clone(&runtime),
            Some(json!(2)),
            &json!({"approved": true, "token": ""}),
        );
        assert!(runtime.lifecycle.has_pending_approval());

        handle_approve_tool(
            Arc::clone(&runtime),
            Some(json!(3)),
            &json!({"approved": true, "token": token}),
        );
        assert!(!runtime.lifecycle.has_pending_approval());
        assert!(ticket.wait_blocking(&runtime.lifecycle, Duration::from_millis(5)));

        handle_approve_tool(
            Arc::clone(&runtime),
            Some(json!(4)),
            &json!({"approved": true, "token": token}),
        );
        assert_eq!(
            String::from_utf8(buf.lock().unwrap().clone())
                .unwrap()
                .matches("no_pending_approval")
                .count(),
            1
        );

        drop(_turn);
        let _ = std::fs::remove_dir_all(&ws);
    }

    #[test]
    fn two_sequential_approvals_resolve_with_own_tokens() {
        let ws = std::env::temp_dir().join(format!("champ-rpc-seq-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&ws);
        std::fs::create_dir_all(&ws).unwrap();
        let (runtime, _buf) = test_approval_runtime(&ws);
        let _turn = runtime.lifecycle.begin_turn().unwrap();

        let first = runtime
            .lifecycle
            .register_approval(Some("edit_file"))
            .unwrap();
        handle_approve_tool(
            Arc::clone(&runtime),
            Some(json!(1)),
            &json!({"approved": true, "token": first.token}),
        );
        assert!(first.wait_blocking(&runtime.lifecycle, Duration::from_millis(5)));

        let second = runtime
            .lifecycle
            .register_approval(Some("write_file"))
            .unwrap();
        handle_approve_tool(
            Arc::clone(&runtime),
            Some(json!(2)),
            &json!({"approved": false, "token": second.token}),
        );
        assert!(!second.wait_blocking(&runtime.lifecycle, Duration::from_millis(5)));
        assert!(!runtime.lifecycle.has_pending_approval());

        drop(_turn);
        let _ = std::fs::remove_dir_all(&ws);
    }

    #[test]
    fn bounded_rpc_line_reader_accepts_exact_limit_and_rejects_limit_plus_one() {
        let exact = "x".repeat(16);
        let mut input = std::io::Cursor::new(format!("{exact}\n{}\n", "y".repeat(17)));
        assert_eq!(
            read_bounded_rpc_line(&mut input, 16).unwrap(),
            Some(BoundedLine::Line(exact))
        );
        assert_eq!(
            read_bounded_rpc_line(&mut input, 16).unwrap(),
            Some(BoundedLine::TooLong)
        );
        assert_eq!(read_bounded_rpc_line(&mut input, 16).unwrap(), None);
    }

    #[test]
    fn bounded_rpc_line_reader_drains_oversize_line_without_newline_allocation() {
        struct ChunkedReader {
            chunks: Vec<Vec<u8>>,
            idx: usize,
        }
        impl std::io::Read for ChunkedReader {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                if self.idx >= self.chunks.len() {
                    return Ok(0);
                }
                let n = buf.len().min(self.chunks[self.idx].len());
                buf[..n].copy_from_slice(&self.chunks[self.idx][..n]);
                self.chunks[self.idx].drain(..n);
                if self.chunks[self.idx].is_empty() {
                    self.idx += 1;
                }
                Ok(n)
            }
        }
        let mut chunks: Vec<Vec<u8>> = (0..64).map(|_| vec![b'z'; 8]).collect();
        chunks.push(b"\n{\"id\":1}\n".to_vec());
        let mut reader = std::io::BufReader::with_capacity(4, ChunkedReader { chunks, idx: 0 });
        assert_eq!(
            read_bounded_rpc_line(&mut reader, 16).unwrap(),
            Some(BoundedLine::TooLong)
        );
        assert_eq!(
            read_bounded_rpc_line(&mut reader, 16).unwrap(),
            Some(BoundedLine::Line("{\"id\":1}".into()))
        );
        assert_eq!(read_bounded_rpc_line(&mut reader, 16).unwrap(), None);
    }

    #[test]
    fn rpc_v2_parity_methods_capabilities_plan_steer_fork_search_and_rewind_work() {
        let _guard = crate::security::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let home = std::env::temp_dir().join(format!("champ-rpc-p2-home-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(home.join(".champ")).unwrap();
        let prev_home = std::env::var_os("HOME");
        let prev_champ_home = std::env::var_os("CHAMP_HOME");
        let prev_profile = std::env::var_os("CHAMP_PERMISSION_PROFILE");
        std::env::set_var("HOME", &home);
        std::env::set_var("CHAMP_HOME", &home);
        std::env::remove_var("CHAMP_PERMISSION_PROFILE");
        struct RestoreEnv {
            home: Option<std::ffi::OsString>,
            champ_home: Option<std::ffi::OsString>,
            profile: Option<std::ffi::OsString>,
        }
        impl Drop for RestoreEnv {
            fn drop(&mut self) {
                match self.home.take() {
                    Some(v) => std::env::set_var("HOME", v),
                    None => std::env::remove_var("HOME"),
                }
                match self.champ_home.take() {
                    Some(v) => std::env::set_var("CHAMP_HOME", v),
                    None => std::env::remove_var("CHAMP_HOME"),
                }
                match self.profile.take() {
                    Some(v) => std::env::set_var("CHAMP_PERMISSION_PROFILE", v),
                    None => std::env::remove_var("CHAMP_PERMISSION_PROFILE"),
                }
            }
        }
        let _restore = RestoreEnv {
            home: prev_home,
            champ_home: prev_champ_home,
            profile: prev_profile,
        };

        let ws = std::env::temp_dir().join(format!("champ-rpc-p2-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&ws);
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::write(ws.join("note.txt"), "before\n").unwrap();

        let cp_id = crate::session_log::create_file_checkpoint(
            &ws,
            "rpc-p2-sess",
            &["note.txt".to_string()],
        )
        .expect("checkpoint");
        std::fs::write(ws.join("note.txt"), "after\n").unwrap();
        let _ = crate::session_log::append_agent_turn(
            &ws,
            Some("rpc-p2-sess"),
            "gpt-4.1",
            "find authentication handler",
            "found auth",
        );

        let flags = Flags {
            cwd: ws.display().to_string(),
            session: Some("rpc-p2-sess".into()),
            base_url: Some("http://127.0.0.1:9".into()),
            model: Some("gpt-4.1".into()),
            ..Flags::default()
        };

        let requests = [
            json!({"id": 1, "method": "get_capabilities"}),
            json!({"id": 2, "method": "set_plan_mode", "params": {"enabled": true}}),
            json!({"id": 3, "method": "get_state"}),
            json!({"id": 4, "method": "steer", "params": {"text": "focus on tests"}}),
            json!({"id": 5, "method": "search_sessions", "params": {"query": "authentication"}}),
            json!({"id": 6, "method": "rewind", "params": {"checkpointId": cp_id}}),
            json!({"id": 7, "method": "fork_session", "params": {"newSessionId": "rpc-p2-fork"}}),
        ]
        .iter()
        .map(|v| format!("{v}\n"))
        .collect::<String>();

        let out_buf: Arc<Mutex<Vec<u8>>> = Arc::new(Mutex::new(Vec::new()));
        struct SharedBuf(Arc<Mutex<Vec<u8>>>);
        impl Write for SharedBuf {
            fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
                self.0.lock().unwrap().extend_from_slice(buf);
                Ok(buf.len())
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }

        let code = run_rpc_with_io(
            &ws,
            &flags,
            io::Cursor::new(requests),
            SharedBuf(Arc::clone(&out_buf)),
        );
        assert_eq!(code, 0);

        let raw = String::from_utf8(out_buf.lock().unwrap().clone()).unwrap();
        let replies: Vec<Value> = raw
            .lines()
            .filter(|l| !l.trim().is_empty())
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();

        let by_id = |target: i64| {
            replies
                .iter()
                .find(|v| v.get("id").and_then(|x| x.as_i64()) == Some(target))
                .expect("reply for id")
        };

        assert_eq!(by_id(1)["ok"], true);
        assert_eq!(by_id(1)["result"]["capabilitiesVersion"], 2);
        assert_eq!(by_id(1)["result"]["features"]["midTurnSteering"], true);

        assert_eq!(
            by_id(2)["ok"],
            true,
            "set_plan_mode failed: {}",
            by_id(2)
        );
        assert_eq!(by_id(2)["result"]["mode"], "plan");

        assert_eq!(by_id(3)["result"]["planMode"], true);
        assert_eq!(by_id(4)["result"]["queued"], 1);

        let found = by_id(5)["result"]["sessions"].as_array().unwrap();
        assert!(found.iter().any(|s| s["sessionId"] == "rpc-p2-sess"));

        assert_eq!(by_id(6)["ok"], true);
        assert_eq!(std::fs::read_to_string(ws.join("note.txt")).unwrap(), "before\n");

        assert_eq!(by_id(7)["ok"], true);
        assert_eq!(by_id(7)["result"]["sessionId"], "rpc-p2-fork");

        let _ = std::fs::remove_dir_all(&ws);
        let _ = std::fs::remove_dir_all(&home);
    }
}
