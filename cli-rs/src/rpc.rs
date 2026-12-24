//! NDJSON RPC server (`champ --rpc`), compatible with `src/cli/rpc.ts` + runtime parity extensions.

use std::io::{self, BufRead, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

use crate::agent::llm::list_configured_models;
use crate::agent::{self, llm, AgentRuntimeContext, TurnHooks};
use crate::args::Flags;
use crate::config_cmd::read_providers_document;
use crate::session;

pub const RPC_PROTOCOL_VERSION: u32 = 1;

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
pub const RPC_EXTENSION_METHODS: &[&str] = &["compact", "list_models", "list_mcp", "list_lsp"];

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
    worker: Mutex<Option<JoinHandle<()>>>,
    writer: Mutex<Box<dyn Write + Send>>,
}

struct BusyResetGuard {
    st: Arc<RpcRuntime>,
}

impl Drop for BusyResetGuard {
    fn drop(&mut self) {
        *self.st.busy.lock().unwrap_or_else(|e| e.into_inner()) = false;
        *self.st.approval.lock().unwrap_or_else(|e| e.into_inner()) = None;
        self.st.abort.store(false, Ordering::SeqCst);
    }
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

    fn get_state(&self, workspace: &Path) -> Value {
        let snap = self
            .snapshot
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let mode = self
            .mode
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let session_id = self
            .session_id
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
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
    let Ok(rt) = tokio::runtime::Runtime::new() else {
        return 1;
    };
    let rt = Arc::new(rt);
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
        worker: Mutex::new(None),
        writer: Mutex::new(Box::new(writer)),
    });

    for line in reader.lines().map_while(Result::ok) {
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

    runtime.abort.store(true, Ordering::SeqCst);
    if let Some(p) = runtime
        .approval
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take()
    {
        let _ = p.tx.send(false);
    }
    runtime.join_worker();
    rt.block_on(async {
        runtime.ctx.lock().await.shutdown().await;
    });
    0
}

fn handle_abort(runtime: Arc<RpcRuntime>, id: Option<Value>) {
    let was_busy = *runtime.busy.lock().unwrap_or_else(|e| e.into_inner());
    runtime.abort.store(true, Ordering::SeqCst);
    if let Some(p) = runtime
        .approval
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take()
    {
        let _ = p.tx.send(false);
    }
    runtime.reply_ok(id, json!({ "aborted": was_busy }));
}

fn handle_compact(runtime: Arc<RpcRuntime>, id: Option<Value>) {
    let mut busy = runtime.busy.lock().unwrap_or_else(|e| e.into_inner());
    if *busy {
        runtime.reply_error(id, "busy", "cannot compact while a prompt is running");
        return;
    }
    *busy = true;
    drop(busy);

    runtime.abort.store(false, Ordering::SeqCst);
    let st = Arc::clone(&runtime);
    let runner = Arc::clone(&runtime);
    runner.spawn_worker(move || {
        let _reset_guard = BusyResetGuard { st: Arc::clone(&st) };
        let report = st.rt.block_on(async {
            let mut g = st.ctx.lock().await;
            let rep = g.compact(true).await;
            st.refresh_snapshot_from_ctx(&g).await;
            rep
        });
        drop(_reset_guard);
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

fn handle_get_session(workspace: &Path, runtime: Arc<RpcRuntime>, id: Option<Value>) {
    let session_id = runtime
        .session_id
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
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
    let token = params.get("token").and_then(|v| v.as_str());
    let mut slot = runtime.approval.lock().unwrap_or_else(|e| e.into_inner());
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
    let mut busy = runtime.busy.lock().unwrap_or_else(|e| e.into_inner());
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
    let runner = Arc::clone(&runtime);
    let max_iter = flags.max_iterations.unwrap_or(40);
    let response_id = id;

    runner.spawn_worker(move || {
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
                    *st.approval.lock().unwrap_or_else(|e| e.into_inner()) =
                        Some(PendingApproval {
                            token: token.clone(),
                            tx,
                        });
                    if st.abort.load(Ordering::SeqCst) {
                        *st.approval.lock().unwrap_or_else(|e| e.into_inner()) = None;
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
                            *st.approval.lock().unwrap_or_else(|e| e.into_inner()) = None;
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
                if status != "cancelled" && !st.abort.load(Ordering::SeqCst) {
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

        let was_aborted = st.abort.load(Ordering::SeqCst);
        drop(_reset_guard);

        match outcome {
            Ok((reply, status)) => {
                let aborted = status == "cancelled" || was_aborted;
                let terminal: &str = if aborted {
                    "cancelled"
                } else {
                    &status
                };
                st.reply_ok(
                    response_id,
                    json!({
                        "text": reply,
                        "status": terminal,
                        "aborted": aborted,
                    }),
                );
            }
            Err(e) => {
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

        let rt = Arc::new(tokio::runtime::Runtime::new().unwrap());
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
            rt: Arc::clone(&rt),
            ctx: Arc::new(tokio::sync::Mutex::new(ctx)),
            snapshot: Mutex::new(RpcSnapshot {
                model: "llama3.2".into(),
                provider: "ollama".into(),
                tools: Vec::new(),
                mcp_servers: json!([]),
                lsp_servers: json!([]),
            }),
            abort: Arc::new(AtomicBool::new(true)),
            busy: Mutex::new(true),
            mode: Mutex::new("agent".into()),
            session_id: Mutex::new(Some("s-poison".into())),
            approval: Mutex::new(None),
            worker: Mutex::new(None),
            writer: Mutex::new(Box::new(Vec::<u8>::new())),
        });

        let r1 = Arc::clone(&runtime);
        let _ = std::thread::spawn(move || {
            let _g = r1.busy.lock().unwrap();
            panic!("poison busy");
        })
        .join();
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
        let r4 = Arc::clone(&runtime);
        let _ = std::thread::spawn(move || {
            let _g = r4.approval.lock().unwrap();
            panic!("poison approval");
        })
        .join();
        let r5 = Arc::clone(&runtime);
        let _ = std::thread::spawn(move || {
            let _g = r5.writer.lock().unwrap();
            panic!("poison writer");
        })
        .join();

        assert!(runtime.busy.is_poisoned());
        assert!(runtime.snapshot.is_poisoned());
        assert!(runtime.mode.is_poisoned());
        assert!(runtime.approval.is_poisoned());
        assert!(runtime.writer.is_poisoned());

        {
            let _guard = BusyResetGuard {
                st: Arc::clone(&runtime),
            };
        }
        assert!(!*runtime.busy.lock().unwrap_or_else(|e| e.into_inner()));
        assert!(!runtime.abort.load(Ordering::SeqCst));

        let state = runtime.get_state(&ws);
        assert_eq!(state["busy"], false);
        assert_eq!(state["aborting"], false);
        assert_eq!(state["model"], "llama3.2");

        handle_abort(Arc::clone(&runtime), Some(json!(1)));
        handle_set_mode(Arc::clone(&runtime), Some(json!(2)), &json!({"mode": "autonomous"}));
        handle_approve_tool(
            Arc::clone(&runtime),
            Some(json!(3)),
            &json!({"approved": true}),
        );

        let _ = std::fs::remove_dir_all(&ws);
    }
}
