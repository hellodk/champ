//! Enterprise HTTP/SSE server (`champ server`) and remote client (`champ connect`).

use std::collections::HashMap;
use std::fs;
use std::future::Future;
use std::io::{self, BufRead, Write as IoWrite};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use bytes::Bytes;
use http_body_util::{BodyExt, Full, StreamBody};
use hyper::body::{Frame, Incoming};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::{TokioIo, TokioTimer};
use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::TcpListener;
use tokio::sync::{broadcast, Mutex, Semaphore};

use crate::agent::llm::list_configured_models;
use crate::agent::runtime_lifecycle::{
    InterfaceKind, LifecycleError, RuntimeLifecycle, TerminalStatus,
};
use crate::agent::{self, AgentRuntimeContext, TurnHooks};
use crate::args::Flags;
use crate::config_cmd::champ_home;

type BoxBody = http_body_util::combinators::BoxBody<Bytes, std::convert::Infallible>;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TeamRunRecord {
    pub run_id: String,
    pub team: String,
    pub task: String,
    pub status: String,
    pub output: Option<String>,
    pub error: Option<String>,
    pub started_at: u64,
    pub finished_at: Option<u64>,
}

struct SessionSlot {
    ctx: Arc<Mutex<AgentRuntimeContext>>,
    lifecycle: Arc<RuntimeLifecycle>,
    last_used: AtomicU64,
}

#[derive(Debug)]
enum SessionLookupErr {
    InvalidId(String),
    Saturated(String),
    Internal(String),
}

pub struct ServerState {
    workspace: PathBuf,
    flags: Flags,
    token: String,
    sessions: Mutex<HashMap<String, Arc<SessionSlot>>>,
    session_seq: AtomicU64,
    max_sessions: usize,
    max_active_runs: usize,
    runs: Mutex<HashMap<String, TeamRunRecord>>,
    run_aborts: Mutex<HashMap<String, Arc<AtomicBool>>>,
    run_seq: AtomicU64,
    requests_total: AtomicU64,
    turns_total: AtomicU64,
    errors_total: AtomicU64,
    prompt_tokens_total: AtomicU64,
    completion_tokens_total: AtomicU64,
    tokens_total: AtomicU64,
    estimated_cost_micro_usd_total: AtomicU64,
    event_tx: broadcast::Sender<String>,
    replay_log: Arc<crate::server_sse::SseReplayLog>,
    leases: Arc<crate::server_sse::SessionLeaseRegistry>,
    mcp_tools_cache: Mutex<Option<(std::time::Instant, Vec<Value>)>>,
}

pub fn is_valid_http_session_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_SESSION_ID_LEN
        && !id.contains("..")
        && crate::session::is_valid_session_id(id)
}

fn server_auto_approve(flags: &Flags) -> bool {
    crate::policy_cmd::resolve_permission_profile_for_flags(flags)
        .is_ok_and(crate::policy_cmd::PermissionProfile::auto_approve)
}

impl ServerState {
    pub fn new(workspace: &Path, flags: &Flags, token: String) -> Self {
        let (event_tx, _) = broadcast::channel(128);
        Self {
            workspace: workspace.to_path_buf(),
            flags: flags.clone(),
            token,
            sessions: Mutex::new(HashMap::new()),
            session_seq: AtomicU64::new(0),
            max_sessions: MAX_SERVER_SESSIONS,
            max_active_runs: MAX_ACTIVE_TEAM_RUNS,
            runs: Mutex::new(HashMap::new()),
            run_aborts: Mutex::new(HashMap::new()),
            run_seq: AtomicU64::new(0),
            requests_total: AtomicU64::new(0),
            turns_total: AtomicU64::new(0),
            errors_total: AtomicU64::new(0),
            prompt_tokens_total: AtomicU64::new(0),
            completion_tokens_total: AtomicU64::new(0),
            tokens_total: AtomicU64::new(0),
            estimated_cost_micro_usd_total: AtomicU64::new(0),
            event_tx,
            replay_log: Arc::new(crate::server_sse::SseReplayLog::new(256)),
            leases: Arc::new(crate::server_sse::SessionLeaseRegistry::default()),
            mcp_tools_cache: Mutex::new(None),
        }
    }

    pub async fn invalidate_mcp_tools_cache(&self) {
        *self.mcp_tools_cache.lock().await = None;
    }

    /// Return cached MCP tool specs (60s TTL) so `GET /v1/tools` does not spawn
    /// and tear down workspace MCP servers on every HTTP request (#797).
    async fn cached_mcp_tool_specs(&self, read_only: bool) -> Vec<Value> {
        const MCP_TOOLS_CACHE_TTL: Duration = Duration::from_secs(60);
        {
            let guard = self.mcp_tools_cache.lock().await;
            if let Some((at, ref cached)) = *guard {
                if at.elapsed() < MCP_TOOLS_CACHE_TTL {
                    return cached.clone();
                }
            }
        }
        let mut mcp =
            crate::mcp_client::McpManager::connect_workspace_async(&self.workspace).await;
        let specs = mcp.tool_specs_for_mode(read_only);
        mcp.shutdown().await;
        *self.mcp_tools_cache.lock().await = Some((std::time::Instant::now(), specs.clone()));
        specs
    }

    pub fn replay_log(&self) -> &crate::server_sse::SseReplayLog {
        &self.replay_log
    }

    pub fn leases(&self) -> &crate::server_sse::SessionLeaseRegistry {
        &self.leases
    }

    pub fn with_limits(mut self, max_sessions: usize, max_active_runs: usize) -> Self {
        self.max_sessions = max_sessions.max(1);
        self.max_active_runs = max_active_runs.max(1);
        self
    }

    pub fn flags(&self) -> &Flags {
        &self.flags
    }

    pub async fn session_count(&self) -> usize {
        self.sessions.lock().await.len()
    }

    pub async fn has_session(&self, id: &str) -> bool {
        self.sessions.lock().await.contains_key(id)
    }

    async fn get_or_create_session(&self, id: &str) -> Result<Arc<SessionSlot>, SessionLookupErr> {
        if !is_valid_http_session_id(id) {
            return Err(SessionLookupErr::InvalidId(format!(
                "invalid session id: {id}"
            )));
        }
        {
            let guard = self.sessions.lock().await;
            if let Some(s) = guard.get(id) {
                let seq = self.session_seq.fetch_add(1, Ordering::Relaxed) + 1;
                s.last_used.store(seq, Ordering::Relaxed);
                return Ok(Arc::clone(s));
            }
        }
        let ep = agent::resolve_flags_endpoint(&self.flags)
            .map_err(|e| SessionLookupErr::Internal(e.to_string()))?;
        let ro = agent::permission_read_only(&self.flags);
        let auto = server_auto_approve(&self.flags);
        let mut ctx = AgentRuntimeContext::new(&self.workspace, ep, ro, auto).await;
        let _ = ctx.load_session(id);
        let seq = self.session_seq.fetch_add(1, Ordering::Relaxed) + 1;
        let new_slot = Arc::new(SessionSlot {
            ctx: Arc::new(Mutex::new(ctx)),
            lifecycle: RuntimeLifecycle::new(InterfaceKind::Server, Some(id.to_string())),
            last_used: AtomicU64::new(seq),
        });

        let mut evicted: Vec<Arc<SessionSlot>> = Vec::new();
        let chosen = {
            let mut guard = self.sessions.lock().await;
            if let Some(existing) = guard.get(id) {
                let hit_seq = self.session_seq.fetch_add(1, Ordering::Relaxed) + 1;
                existing.last_used.store(hit_seq, Ordering::Relaxed);
                Arc::clone(existing)
            } else {
                while guard.len() >= self.max_sessions {
                    let victim = guard
                        .iter()
                        .filter(|(_, slot)| slot.ctx.try_lock().is_ok())
                        .min_by_key(|(_, slot)| slot.last_used.load(Ordering::Relaxed))
                        .map(|(k, _)| k.clone());
                    let Some(victim_key) = victim else {
                        drop(guard);
                        new_slot.ctx.lock().await.shutdown().await;
                        return Err(SessionLookupErr::Saturated(
                            "all server session slots are currently busy".into(),
                        ));
                    };
                    if let Some(old_slot) = guard.remove(&victim_key) {
                        evicted.push(old_slot);
                    }
                }
                guard.insert(id.to_string(), Arc::clone(&new_slot));
                Arc::clone(&new_slot)
            }
        };

        if !Arc::ptr_eq(&chosen, &new_slot) {
            new_slot.lifecycle.close();
            new_slot.ctx.lock().await.shutdown().await;
        }
        for old in evicted {
            old.lifecycle.close();
            old.ctx.lock().await.shutdown().await;
        }
        Ok(chosen)
    }
}

pub fn token_path() -> PathBuf {
    champ_home().join(".champ").join("server-token.txt")
}

pub fn load_or_create_token() -> crate::error::ChampResult<String> {
    use crate::error::ChampError;
    if let Ok(t) = std::env::var("CHAMP_SERVER_TOKEN") {
        let trimmed = t.trim();
        if !trimmed.is_empty() {
            return Ok(trimmed.to_string());
        }
    }
    let path = token_path();
    if let Ok(meta) = fs::symlink_metadata(&path) {
        if meta.file_type().is_symlink() {
            return Err(ChampError::policy_denied(
                Some("server-token".into()),
                "refusing symlink server-token.txt",
            ));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&path, fs::Permissions::from_mode(0o600));
        }
        if let Ok(existing) = fs::read_to_string(&path) {
            let trimmed = existing.trim();
            if trimmed.len() == 64 && trimmed.chars().all(|c| c.is_ascii_hexdigit()) {
                return Ok(trimmed.to_string());
            }
        }
    }
    let tok = crate::security::try_random_hex(32).map_err(ChampError::internal)?;
    crate::security::write_atomic_secure(&path, format!("{tok}\n").as_bytes(), true)
        .map_err(ChampError::config)?;
    Ok(tok)
}

const MAX_HTTP_BODY: usize = 2 * 1024 * 1024;
const MAX_HTTP_AUDIT_EVENTS: usize = 50;
const MAX_HTTP_AUDIT_BYTES: usize = 256 * 1024;
const MAX_SERVER_SESSIONS: usize = 128;
const MAX_SESSION_ID_LEN: usize = 128;
const MAX_SERVER_RUNS: usize = 200;
const MAX_ACTIVE_TEAM_RUNS: usize = 8;
const MAX_HTTP_CONNECTIONS: usize = 128;
const HTTP_HEADER_READ_TIMEOUT: Duration = Duration::from_secs(15);
const HTTP_BODY_READ_TIMEOUT: Duration = Duration::from_secs(30);
const HTTP_WRITE_TIMEOUT: Duration = Duration::from_secs(30);

struct TimeoutWriteIo<S> {
    inner: S,
    write_timeout: Duration,
    write_deadline: Option<Pin<Box<tokio::time::Sleep>>>,
}

impl<S> TimeoutWriteIo<S> {
    fn new(inner: S, write_timeout: Duration) -> Self {
        Self {
            inner,
            write_timeout,
            write_deadline: None,
        }
    }
}

impl<S: AsyncRead + Unpin> AsyncRead for TimeoutWriteIo<S> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_read(cx, buf)
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for TimeoutWriteIo<S> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let res = Pin::new(&mut self.inner).poll_write(cx, buf);
        match res {
            Poll::Ready(out) => {
                self.write_deadline = None;
                Poll::Ready(out)
            }
            Poll::Pending => {
                let timeout = self.write_timeout;
                let deadline = self
                    .write_deadline
                    .get_or_insert_with(|| Box::pin(tokio::time::sleep(timeout)));
                if deadline.as_mut().poll(cx).is_ready() {
                    self.write_deadline = None;
                    return Poll::Ready(Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "HTTP response write timeout",
                    )));
                }
                Poll::Pending
            }
        }
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let res = Pin::new(&mut self.inner).poll_flush(cx);
        match res {
            Poll::Ready(out) => {
                self.write_deadline = None;
                Poll::Ready(out)
            }
            Poll::Pending => {
                let timeout = self.write_timeout;
                let deadline = self
                    .write_deadline
                    .get_or_insert_with(|| Box::pin(tokio::time::sleep(timeout)));
                if deadline.as_mut().poll(cx).is_ready() {
                    self.write_deadline = None;
                    return Poll::Ready(Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "HTTP response flush timeout",
                    )));
                }
                Poll::Pending
            }
        }
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

enum BodyReadErr {
    TooLarge,
    Timeout,
    BadRequest(String),
}

impl BodyReadErr {
    fn into_response(self) -> Response<BoxBody> {
        match self {
            Self::TooLarge => json_response(
                StatusCode::PAYLOAD_TOO_LARGE,
                json!({ "error": format!("request body exceeds {MAX_HTTP_BODY} bytes") }),
            ),
            Self::Timeout => json_response(
                StatusCode::REQUEST_TIMEOUT,
                json!({ "error": "request body read timed out" }),
            ),
            Self::BadRequest(msg) => {
                json_response(StatusCode::BAD_REQUEST, json!({ "error": msg }))
            }
        }
    }
}

fn json_response(status: StatusCode, body: Value) -> Response<BoxBody> {
    let bytes = Bytes::from(body.to_string());
    Response::builder()
        .status(status)
        .header("Content-Type", "application/json")
        .body(Full::new(bytes.clone()).boxed())
        .unwrap_or_else(|_| {
            let mut res = Response::new(Full::new(bytes).boxed());
            *res.status_mut() = status;
            res
        })
}

fn text_response(status: StatusCode, content_type: &str, body: String) -> Response<BoxBody> {
    let bytes = Bytes::from(body);
    Response::builder()
        .status(status)
        .header("Content-Type", content_type)
        .body(Full::new(bytes.clone()).boxed())
        .unwrap_or_else(|_| {
            let mut res = Response::new(Full::new(bytes).boxed());
            *res.status_mut() = status;
            res
        })
}

async fn read_json_body(req: Request<Incoming>) -> Result<Value, BodyReadErr> {
    let limited = http_body_util::Limited::new(req.into_body(), MAX_HTTP_BODY);
    let collected = match tokio::time::timeout(HTTP_BODY_READ_TIMEOUT, limited.collect()).await {
        Ok(res) => res,
        Err(_) => return Err(BodyReadErr::Timeout),
    };
    let bytes = match collected {
        Ok(c) => c.to_bytes(),
        Err(e) => {
            if e.is::<http_body_util::LengthLimitError>() {
                return Err(BodyReadErr::TooLarge);
            }
            return Err(BodyReadErr::BadRequest(format!("request body error: {e}")));
        }
    };
    if bytes.is_empty() {
        return Ok(json!({}));
    }
    serde_json::from_slice::<Value>(&bytes)
        .map_err(|e| BodyReadErr::BadRequest(format!("invalid JSON: {e}")))
}

pub async fn handle_http_request(
    state: Arc<ServerState>,
    req: Request<Incoming>,
) -> Result<Response<BoxBody>, std::convert::Infallible> {
    state.requests_total.fetch_add(1, Ordering::Relaxed);

    let auth = req
        .headers()
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let provided = auth.strip_prefix("Bearer ").unwrap_or("");
    if provided.is_empty() || !crate::security::constant_time_eq_secret(provided, &state.token) {
        return Ok(json_response(
            StatusCode::UNAUTHORIZED,
            json!({ "error": "Unauthorized. Include Authorization: Bearer <token> header." }),
        ));
    }

    let method = req.method().clone();
    let path = req.uri().path().to_string();

    if method == Method::GET && path == "/health" {
        let ep = agent::resolve_flags_endpoint(&state.flags).ok();
        return Ok(json_response(
            StatusCode::OK,
            json!({
                "ok": true,
                "version": crate::version_string(),
                "workspace": state.workspace.display().to_string(),
                "model": ep.as_ref().map(|e| e.model.as_str()),
                "provider": ep.as_ref().map(|e| e.kind.as_str()),
            }),
        ));
    }

    if method == Method::GET && path == "/metrics" {
        let active_runs = state
            .runs
            .lock()
            .await
            .values()
            .filter(|r| r.status == "running")
            .count();
        let cost_usd =
            state.estimated_cost_micro_usd_total.load(Ordering::Relaxed) as f64 / 1_000_000.0;
        let body = format!(
            "# TYPE champ_http_requests_total counter\nchamp_http_requests_total {}\n\
             # TYPE champ_agent_turns_total counter\nchamp_agent_turns_total {}\n\
             # TYPE champ_agent_errors_total counter\nchamp_agent_errors_total {}\n\
             # TYPE champ_active_runs gauge\nchamp_active_runs {}\n\
             # TYPE champ_prompt_tokens_total counter\nchamp_prompt_tokens_total {}\n\
             # TYPE champ_completion_tokens_total counter\nchamp_completion_tokens_total {}\n\
             # TYPE champ_tokens_total counter\nchamp_tokens_total {}\n\
             # TYPE champ_estimated_cost_usd_total counter\nchamp_estimated_cost_usd_total {:.6}\n",
            state.requests_total.load(Ordering::Relaxed),
            state.turns_total.load(Ordering::Relaxed),
            state.errors_total.load(Ordering::Relaxed),
            active_runs,
            state.prompt_tokens_total.load(Ordering::Relaxed),
            state.completion_tokens_total.load(Ordering::Relaxed),
            state.tokens_total.load(Ordering::Relaxed),
            cost_usd
        );
        return Ok(text_response(
            StatusCode::OK,
            "text/plain; version=0.0.4",
            body,
        ));
    }

    if method == Method::GET && path == "/v1/models" {
        return Ok(json_response(
            StatusCode::OK,
            json!({ "models": list_configured_models() }),
        ));
    }

    if method == Method::GET && path == "/v1/tools" {
        let ro = agent::permission_read_only(&state.flags);
        let auto = server_auto_approve(&state.flags);
        let mut tools = crate::agent::tools::tool_specs(ro, None);
        tools.extend(state.cached_mcp_tool_specs(ro).await);
        tools.extend(crate::lsp_manager::LspManager::tool_specs());
        tools.extend(crate::plugins::custom_tool_specs(&state.workspace, ro));
        if !ro {
            tools.push(crate::agent::subagents::subagent_tool_spec());
        }
        let layers = match crate::policy_cmd::load_policy_layers_struct(&state.workspace, None) {
            Ok(l) => l,
            Err(e) => {
                state.errors_total.fetch_add(1, Ordering::Relaxed);
                return Ok(json_response(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    json!({ "error": format!("failed to load tool policy: {e}") }),
                ));
            }
        };
        tools.retain(|spec| {
            let Some(name) = spec
                .get("function")
                .and_then(|f| f.get("name"))
                .and_then(|n| n.as_str())
            else {
                return false;
            };
            let eval = crate::policy_cmd::evaluate_effective_tool_policy(
                &layers,
                Some(&state.workspace),
                name,
                &json!({}),
                false,
                false,
                auto,
            );
            eval.decision != "DENY"
        });
        return Ok(json_response(StatusCode::OK, json!({ "tools": tools })));
    }

    if method == Method::GET && path == "/v1/events/replay" {
        let last_id = req
            .headers()
            .get("last-event-id")
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.trim().parse::<u64>().ok())
            .unwrap_or(0);
        let frames: String = state
            .replay_log()
            .replay_since(last_id)
            .into_iter()
            .map(|ev| ev.to_sse_frame())
            .collect();
        return Ok(Response::builder()
            .status(StatusCode::OK)
            .header("content-type", "text/event-stream")
            .header("cache-control", "no-cache")
            .body(Full::new(Bytes::from(frames)).boxed())
            .unwrap_or_else(|e| {
                json_response(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    json!({ "error": format!("failed to build SSE response: {e}") }),
                )
            }));
    }

    if method == Method::GET && path == "/v1/audit" {
        let events = crate::audit_log::read_recent_events_json(
            &state.workspace,
            MAX_HTTP_AUDIT_EVENTS,
            MAX_HTTP_AUDIT_BYTES,
        );
        return Ok(json_response(StatusCode::OK, json!({ "events": events })));
    }

    if method == Method::GET && path == "/runs" {
        let mut runs: Vec<TeamRunRecord> = state.runs.lock().await.values().cloned().collect();
        runs.sort_by_key(|a| std::cmp::Reverse(a.started_at));
        runs.truncate(20);
        return Ok(json_response(StatusCode::OK, json!({ "runs": runs })));
    }

    if method == Method::POST && path == "/run-team" {
        let body = match read_json_body(req).await {
            Ok(v) => v,
            Err(e) => return Ok(e.into_response()),
        };
        let team = body
            .get("team")
            .or_else(|| body.get("teamName"))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let task = body
            .get("task")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        if team.is_empty() || task.is_empty() {
            return Ok(json_response(
                StatusCode::BAD_REQUEST,
                json!({ "error": "team and task are required" }),
            ));
        }
        if !crate::session::is_valid_session_id(&team) {
            return Ok(json_response(
                StatusCode::BAD_REQUEST,
                json!({ "error": "invalid team identifier" }),
            ));
        }
        let seq = state.run_seq.fetch_add(1, Ordering::SeqCst) + 1;
        let run_id = format!("run-{}-{}", now_secs(), seq);
        let rec = TeamRunRecord {
            run_id: run_id.clone(),
            team: team.clone(),
            task: task.clone(),
            status: "running".into(),
            output: None,
            error: None,
            started_at: now_secs(),
            finished_at: None,
        };
        let abort = Arc::new(AtomicBool::new(false));
        // Register abort handle before making the run visible or broadcasting `run.started`
        // so immediate POST /run/{id}/abort calls cannot race and miss cancellation.
        state
            .run_aborts
            .lock()
            .await
            .insert(run_id.clone(), Arc::clone(&abort));
        let mut runs_guard = state.runs.lock().await;
        let active_count = runs_guard
            .values()
            .filter(|r| r.status == "running")
            .count();
        if active_count >= state.max_active_runs {
            drop(runs_guard);
            state.run_aborts.lock().await.remove(&run_id);
            return Ok(json_response(
                StatusCode::TOO_MANY_REQUESTS,
                json!({ "error": "server busy: active team run limit reached" }),
            ));
        }
        if runs_guard.len() >= MAX_SERVER_RUNS {
            if let Some(oldest_done) = runs_guard
                .iter()
                .filter(|(_, r)| r.status != "running")
                .min_by_key(|(_, r)| r.started_at)
                .map(|(k, _)| k.clone())
            {
                runs_guard.remove(&oldest_done);
            }
        }
        runs_guard.insert(run_id.clone(), rec);
        drop(runs_guard);
        let _ = state
            .event_tx
            .send(json!({ "type": "run.started", "runId": run_id, "team": team }).to_string());

        let st = Arc::clone(&state);
        let rid = run_id.clone();
        let auto = server_auto_approve(&state.flags);
        let force_ro = agent::permission_read_only(&state.flags);
        tokio::spawn(async move {
            struct TeamRunCleanupGuard {
                state: Arc<ServerState>,
                run_id: String,
                armed: bool,
            }
            impl Drop for TeamRunCleanupGuard {
                fn drop(&mut self) {
                    if !self.armed {
                        return;
                    }
                    let st = Arc::clone(&self.state);
                    let rid = self.run_id.clone();
                    if let Ok(handle) = tokio::runtime::Handle::try_current() {
                        handle.spawn(async move {
                            st.run_aborts.lock().await.remove(&rid);
                            let mut runs = st.runs.lock().await;
                            if let Some(entry) = runs.get_mut(&rid) {
                                if entry.status == "running" {
                                    entry.status = "failed".into();
                                    entry.finished_at = Some(now_secs());
                                    entry.error = Some("team run task panicked".into());
                                    let _ = st.event_tx.send(
                                        json!({
                                            "type": "run.updated",
                                            "runId": rid,
                                            "status": entry.status
                                        })
                                        .to_string(),
                                    );
                                }
                            }
                        });
                    }
                }
            }

            let mut panic_guard = TeamRunCleanupGuard {
                state: Arc::clone(&st),
                run_id: rid.clone(),
                armed: true,
            };
            let res = crate::team_runner::run_team_with_options(
                &st.workspace,
                &team,
                &task,
                auto,
                crate::team_runner::TeamRunOptions {
                    force_read_only: force_ro,
                    ..crate::team_runner::TeamRunOptions::default()
                },
                Some(Arc::clone(&abort)),
            )
            .await;
            st.run_aborts.lock().await.remove(&rid);
            let mut runs = st.runs.lock().await;
            if let Some(entry) = runs.get_mut(&rid) {
                entry.finished_at = Some(now_secs());
                let was_aborted = abort.load(Ordering::SeqCst);
                match res {
                    Ok((code, out, err)) if code == crate::team_runner::EXIT_OK && !was_aborted => {
                        entry.status = "completed".into();
                        entry.output = Some(out);
                        let _ = err;
                    }
                    Ok((_, out, err)) => {
                        entry.status = if was_aborted {
                            "cancelled".into()
                        } else {
                            "failed".into()
                        };
                        entry.error = Some(if !err.is_empty() { err } else { out });
                    }
                    Err(e) => {
                        entry.status = if was_aborted {
                            "cancelled".into()
                        } else {
                            "failed".into()
                        };
                        entry.error = Some(e);
                    }
                }
                let _ = st.event_tx.send(
                    json!({ "type": "run.updated", "runId": rid, "status": entry.status })
                        .to_string(),
                );
            }
            panic_guard.armed = false;
        });

        return Ok(json_response(
            StatusCode::ACCEPTED,
            json!({ "runId": run_id, "status": "running" }),
        ));
    }

    if method == Method::POST && path.starts_with("/run/") {
        let rest = path.trim_start_matches("/run/");
        if let Some(run_id) = rest.strip_suffix("/abort") {
            if let Some(flag) = state.run_aborts.lock().await.get(run_id).cloned() {
                flag.store(true, Ordering::SeqCst);
                return Ok(json_response(StatusCode::OK, json!({ "aborted": true })));
            }
            return Ok(json_response(
                StatusCode::NOT_FOUND,
                json!({ "error": "active run not found" }),
            ));
        }
    }

    if method == Method::GET && path.starts_with("/run/") {
        let rest = path.trim_start_matches("/run/");
        if let Some(run_id) = rest.strip_suffix("/stream") {
            let Some(stream) = open_run_sse_stream(Arc::clone(&state), run_id).await else {
                return Ok(json_response(
                    StatusCode::NOT_FOUND,
                    json!({ "error": "run not found" }),
                ));
            };
            return Ok(Response::builder()
                .status(StatusCode::OK)
                .header("Content-Type", "text/event-stream")
                .header("Cache-Control", "no-cache")
                .body(stream)
                .unwrap_or_else(|e| {
                    json_response(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        json!({ "error": format!("failed to build SSE response: {e}") }),
                    )
                }));
        }
        let runs = state.runs.lock().await;
        if let Some(rec) = runs.get(rest) {
            return Ok(json_response(StatusCode::OK, json!(rec)));
        }
        return Ok(json_response(
            StatusCode::NOT_FOUND,
            json!({ "error": "run not found" }),
        ));
    }

    if method == Method::POST && path == "/chat" {
        let body = match read_json_body(req).await {
            Ok(v) => v,
            Err(e) => return Ok(e.into_response()),
        };
        let message = body
            .get("message")
            .or_else(|| body.get("prompt"))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        if message.is_empty() {
            return Ok(json_response(
                StatusCode::BAD_REQUEST,
                json!({ "error": "message is required" }),
            ));
        }
        let sid = body
            .get("sessionId")
            .and_then(|v| v.as_str())
            .unwrap_or("http-default")
            .to_string();
        if !is_valid_http_session_id(&sid) {
            return Ok(json_response(
                StatusCode::BAD_REQUEST,
                json!({ "error": "invalid sessionId" }),
            ));
        }
        let _lease = match state.leases().try_acquire(&sid, "http-chat") {
            Ok(g) => g,
            Err(msg) => {
                return Ok(json_response(
                    StatusCode::CONFLICT,
                    json!({ "error": msg }),
                ));
            }
        };
        return Ok(run_session_prompt(
            &state,
            &sid,
            &message,
            body.get("model").and_then(|v| v.as_str()),
        )
        .await);
    }

    if path.starts_with("/v1/sessions/") {
        let rest = path.trim_start_matches("/v1/sessions/");
        if let Some((sid, action)) = rest.split_once('/') {
            if !is_valid_http_session_id(sid) {
                return Ok(json_response(
                    StatusCode::BAD_REQUEST,
                    json!({ "error": "invalid session id" }),
                ));
            }
            let wants_sse = req
                .headers()
                .get("accept")
                .and_then(|v| v.to_str().ok())
                .is_some_and(|a| a.to_ascii_lowercase().contains("text/event-stream"));
            match (method.clone(), action) {
                (Method::POST, "prompt") => {
                    let body = match read_json_body(req).await {
                        Ok(v) => v,
                        Err(e) => return Ok(e.into_response()),
                    };
                    let text = body
                        .get("text")
                        .or_else(|| body.get("message"))
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .trim()
                        .to_string();
                    if text.is_empty() {
                        return Ok(json_response(
                            StatusCode::BAD_REQUEST,
                            json!({ "error": "text is required" }),
                        ));
                    }
                    let stream_requested = wants_sse
                        || body.get("stream").and_then(|v| v.as_bool()).unwrap_or(false);
                    let model = body
                        .get("model")
                        .and_then(|v| v.as_str())
                        .map(str::to_string);
                    if stream_requested {
                        return Ok(run_session_prompt_sse(
                            Arc::clone(&state),
                            sid.to_string(),
                            text,
                            model,
                        )
                        .await);
                    }
                    let _lease = match state.leases().try_acquire(sid, "http-prompt") {
                        Ok(g) => g,
                        Err(msg) => {
                            return Ok(json_response(
                                StatusCode::CONFLICT,
                                json!({ "error": msg }),
                            ));
                        }
                    };
                    let resp = run_session_prompt(&state, sid, &text, model.as_deref()).await;
                    state.replay_log().push(
                        "session_turn_completed",
                        json!({ "sessionId": sid }).to_string(),
                    );
                    return Ok(resp);
                }
                (Method::POST, "approve") => {
                    let body = match read_json_body(req).await {
                        Ok(v) => v,
                        Err(e) => return Ok(e.into_response()),
                    };
                    let Some(approved) = body.get("approved").and_then(|v| v.as_bool()) else {
                        return Ok(json_response(
                            StatusCode::BAD_REQUEST,
                            json!({ "error": "approved boolean is required" }),
                        ));
                    };
                    let token = body
                        .get("token")
                        .or_else(|| body.get("approvalId"))
                        .and_then(|v| v.as_str());
                    let slot = match state.sessions.lock().await.get(sid).cloned() {
                        Some(s) => s,
                        None => {
                            return Ok(json_response(
                                StatusCode::NOT_FOUND,
                                json!({ "error": "session not found" }),
                            ));
                        }
                    };
                    match slot.lifecycle.resolve_approval(token, approved) {
                        Ok(_) => {
                            state.replay_log().push(
                                "approval.resolved",
                                json!({ "sessionId": sid, "approved": approved }).to_string(),
                            );
                            return Ok(json_response(
                                StatusCode::OK,
                                json!({ "ok": true, "sessionId": sid, "approved": approved }),
                            ));
                        }
                        Err(e) => {
                            return Ok(json_response(
                                StatusCode::CONFLICT,
                                json!({ "error": format!("{e:?}") }),
                            ));
                        }
                    }
                }
                (Method::POST, "abort") => {
                    if let Some(slot) = state.sessions.lock().await.get(sid).cloned() {
                        slot.lifecycle.cancel();
                        return Ok(json_response(StatusCode::OK, json!({ "aborted": true })));
                    }
                    return Ok(json_response(
                        StatusCode::NOT_FOUND,
                        json!({ "error": "session not found" }),
                    ));
                }
                _ => {}
            }
        } else if method == Method::DELETE {
            if !is_valid_http_session_id(rest) {
                return Ok(json_response(
                    StatusCode::BAD_REQUEST,
                    json!({ "error": "invalid session id" }),
                ));
            }
            if let Some(slot) = state.sessions.lock().await.remove(rest) {
                slot.lifecycle.close();
                tokio::spawn(async move {
                    slot.ctx.lock().await.shutdown().await;
                });
                return Ok(json_response(
                    StatusCode::OK,
                    json!({ "deleted": true, "sessionId": rest }),
                ));
            }
            return Ok(json_response(
                StatusCode::NOT_FOUND,
                json!({ "error": "session not found" }),
            ));
        }
    }

    Ok(json_response(
        StatusCode::NOT_FOUND,
        json!({ "error": format!("not found: {method} {path}") }),
    ))
}

async fn run_session_prompt(
    state: &Arc<ServerState>,
    session_id: &str,
    prompt: &str,
    model_override: Option<&str>,
) -> Response<BoxBody> {
    let slot = match state.get_or_create_session(session_id).await {
        Ok(s) => s,
        Err(SessionLookupErr::InvalidId(e)) => {
            return json_response(StatusCode::BAD_REQUEST, json!({ "error": e }));
        }
        Err(SessionLookupErr::Saturated(e)) => {
            state.errors_total.fetch_add(1, Ordering::Relaxed);
            return json_response(StatusCode::TOO_MANY_REQUESTS, json!({ "error": e }));
        }
        Err(SessionLookupErr::Internal(e)) => {
            state.errors_total.fetch_add(1, Ordering::Relaxed);
            return json_response(StatusCode::INTERNAL_SERVER_ERROR, json!({ "error": e }));
        }
    };
    state.turns_total.fetch_add(1, Ordering::Relaxed);
    let mut ctx = slot.ctx.lock().await;
    let turn = match slot.lifecycle.begin_turn() {
        Ok(guard) => guard,
        Err(LifecycleError::Closed) => {
            return json_response(StatusCode::GONE, json!({ "error": "session is closed" }));
        }
        Err(LifecycleError::Busy) => {
            return json_response(
                StatusCode::CONFLICT,
                json!({ "error": "session is already busy" }),
            );
        }
    };
    if let Some(m) = model_override {
        if let Err(e) = ctx.switch_model(m) {
            let _ = turn.finish(TerminalStatus::Failed);
            return json_response(StatusCode::BAD_REQUEST, json!({ "error": e }));
        }
    }
    let mut hooks = TurnHooks {
        abort: Some(turn.abort_flag()),
        cancel: Some(turn.cancel_handle()),
        ..TurnHooks::default()
    };
    let mut jsonl = None;
    let max_iter = state.flags.max_iterations.unwrap_or(40);
    let usage_before = ctx.cumulative_usage.clone();
    let loop_res = agent::run_loop_with_ctx(
        &mut ctx,
        prompt,
        Some(session_id),
        max_iter,
        true,
        &mut hooks,
        &mut jsonl,
        Some(false),
    )
    .await;
    state.prompt_tokens_total.fetch_add(
        ctx.cumulative_usage
            .prompt_tokens
            .saturating_sub(usage_before.prompt_tokens),
        Ordering::Relaxed,
    );
    state.completion_tokens_total.fetch_add(
        ctx.cumulative_usage
            .completion_tokens
            .saturating_sub(usage_before.completion_tokens),
        Ordering::Relaxed,
    );
    state.tokens_total.fetch_add(
        ctx.cumulative_usage
            .total_tokens
            .saturating_sub(usage_before.total_tokens),
        Ordering::Relaxed,
    );
    let delta_cost =
        (ctx.cumulative_usage.estimated_cost_usd - usage_before.estimated_cost_usd).max(0.0);
    if delta_cost > 0.0 {
        state
            .estimated_cost_micro_usd_total
            .fetch_add((delta_cost * 1_000_000.0).round() as u64, Ordering::Relaxed);
    }
    match loop_res {
        Ok((text, status)) => {
            let terminal = TerminalStatus::from_loop_status(status, turn.is_cancelled());
            let effective = turn.finish(terminal);
            let cancelled = effective == TerminalStatus::Cancelled;
            if !cancelled {
                let _ = crate::session_log::append_agent_turn(
                    &ctx.workspace,
                    Some(session_id),
                    &ctx.endpoint.model,
                    prompt,
                    &text,
                );
            }
            json_response(
                StatusCode::OK,
                json!({
                    "ok": true,
                    "sessionId": session_id,
                    "status": if cancelled { "cancelled" } else { status },
                    "aborted": cancelled,
                    "model": ctx.endpoint.model,
                    "text": text
                }),
            )
        }
        Err(e) => {
            let terminal = if turn.is_cancelled() {
                TerminalStatus::Cancelled
            } else {
                TerminalStatus::Failed
            };
            let _ = turn.finish(terminal);
            state.errors_total.fetch_add(1, Ordering::Relaxed);
            json_response(StatusCode::INTERNAL_SERVER_ERROR, json!({ "error": e }))
        }
    }
}

/// Stream live `message.delta`, `tool.started`, `tool.completed`, `approval.required`,
/// `usage`, and `turn.done` SSE frames for `POST /v1/sessions/{id}/prompt` (#797).
async fn run_session_prompt_sse(
    state: Arc<ServerState>,
    session_id: String,
    prompt: String,
    model_override: Option<String>,
) -> Response<BoxBody> {
    let lease = match state.leases.try_acquire_owned(&session_id, "http-prompt-sse") {
        Ok(g) => g,
        Err(msg) => {
            return json_response(StatusCode::CONFLICT, json!({ "error": msg }));
        }
    };
    let slot = match state.get_or_create_session(&session_id).await {
        Ok(s) => s,
        Err(SessionLookupErr::InvalidId(e)) => {
            return json_response(StatusCode::BAD_REQUEST, json!({ "error": e }));
        }
        Err(SessionLookupErr::Saturated(e)) => {
            return json_response(StatusCode::TOO_MANY_REQUESTS, json!({ "error": e }));
        }
        Err(SessionLookupErr::Internal(e)) => {
            return json_response(StatusCode::INTERNAL_SERVER_ERROR, json!({ "error": e }));
        }
    };
    let turn = match slot.lifecycle.begin_turn() {
        Ok(guard) => guard,
        Err(LifecycleError::Closed) => {
            return json_response(StatusCode::GONE, json!({ "error": "session is closed" }));
        }
        Err(LifecycleError::Busy) => {
            return json_response(
                StatusCode::CONFLICT,
                json!({ "error": "session is already busy" }),
            );
        }
    };

    let (tx, rx) = tokio::sync::mpsc::channel::<String>(128);
    let st = Arc::clone(&state);
    let sid = session_id.clone();
    tokio::spawn(async move {
        let _lease = lease;
        st.turns_total.fetch_add(1, Ordering::Relaxed);
        let mut ctx = slot.ctx.lock().await;
        if let Some(m) = model_override.as_deref() {
            if let Err(e) = ctx.switch_model(m) {
                let _ = turn.finish(TerminalStatus::Failed);
                let frame = format!(
                    "event: error\ndata: {}\n\n",
                    json!({ "sessionId": sid, "error": e })
                );
                let _ = tx.send(frame).await;
                return;
            }
        }
        let tx_text = tx.clone();
        let tx_start = tx.clone();
        let tx_res = tx.clone();
        let tx_app = tx.clone();
        let sid_text = sid.clone();
        let sid_start = sid.clone();
        let sid_res = sid.clone();
        let sid_app = sid.clone();
        let lc_app = Arc::clone(&slot.lifecycle);
        let replay_app = Arc::clone(&st.replay_log);
        let supervised = !server_auto_approve(&st.flags);

        let mut hooks = TurnHooks {
            on_text: Some(Box::new(move |delta| {
                let frame = format!(
                    "event: message.delta\ndata: {}\n\n",
                    json!({ "sessionId": sid_text, "delta": delta })
                );
                let _ = tx_text.try_send(frame);
            })),
            on_tool_start: Some(Box::new(move |tool_id, name, args| {
                let frame = format!(
                    "event: tool.started\ndata: {}\n\n",
                    json!({ "sessionId": sid_start, "id": tool_id, "name": name, "arguments": args })
                );
                let _ = tx_start.try_send(frame);
            })),
            on_tool_result: Some(Box::new(move |tool_id, name, ok, output| {
                let preview: String = output.chars().take(500).collect();
                let frame = format!(
                    "event: tool.completed\ndata: {}\n\n",
                    json!({ "sessionId": sid_res, "id": tool_id, "name": name, "ok": ok, "output": preview })
                );
                let _ = tx_res.try_send(frame);
            })),
            approve: if supervised {
                Some(Box::new(move |req| {
                    let Ok(handle) = lc_app.register_approval(Some(&req.tool_name)) else {
                        return false;
                    };
                    let payload = json!({
                        "sessionId": sid_app,
                        "approvalId": handle.token,
                        "tool": req.tool_name,
                        "reason": req.policy_reason,
                    });
                    replay_app.push("approval.required", payload.to_string());
                    let _ = tx_app.try_send(format!("event: approval.required\ndata: {payload}\n\n"));
                    handle.wait_blocking(&lc_app, Duration::from_secs(60))
                }))
            } else {
                None
            },
            abort: Some(turn.abort_flag()),
            cancel: Some(turn.cancel_handle()),
            ..TurnHooks::default()
        };
        let mut jsonl = None;
        let max_iter = st.flags.max_iterations.unwrap_or(40);
        let usage_before = ctx.cumulative_usage.clone();
        let loop_res = agent::run_loop_with_ctx(
            &mut ctx,
            &prompt,
            Some(&sid),
            max_iter,
            !supervised,
            &mut hooks,
            &mut jsonl,
            Some(false),
        )
        .await;
        let prompt_toks = ctx
            .cumulative_usage
            .prompt_tokens
            .saturating_sub(usage_before.prompt_tokens);
        let comp_toks = ctx
            .cumulative_usage
            .completion_tokens
            .saturating_sub(usage_before.completion_tokens);
        let total_toks = ctx
            .cumulative_usage
            .total_tokens
            .saturating_sub(usage_before.total_tokens);
        let delta_cost =
            (ctx.cumulative_usage.estimated_cost_usd - usage_before.estimated_cost_usd).max(0.0);
        st.prompt_tokens_total
            .fetch_add(prompt_toks, Ordering::Relaxed);
        st.completion_tokens_total
            .fetch_add(comp_toks, Ordering::Relaxed);
        st.tokens_total.fetch_add(total_toks, Ordering::Relaxed);
        if delta_cost > 0.0 {
            st.estimated_cost_micro_usd_total
                .fetch_add((delta_cost * 1_000_000.0).round() as u64, Ordering::Relaxed);
        }
        let usage_frame = format!(
            "event: usage\ndata: {}\n\n",
            json!({
                "sessionId": sid,
                "promptTokens": prompt_toks,
                "completionTokens": comp_toks,
                "totalTokens": total_toks,
                "estimatedCostUsd": delta_cost,
            })
        );
        let _ = tx.send(usage_frame).await;

        match loop_res {
            Ok((text, status)) => {
                let terminal = TerminalStatus::from_loop_status(status, turn.is_cancelled());
                let effective = turn.finish(terminal);
                let cancelled = effective == TerminalStatus::Cancelled;
                if !cancelled {
                    let _ = crate::session_log::append_agent_turn(
                        &ctx.workspace,
                        Some(&sid),
                        &ctx.endpoint.model,
                        &prompt,
                        &text,
                    );
                }
                let done_frame = format!(
                    "event: turn.done\ndata: {}\n\n",
                    json!({
                        "ok": true,
                        "sessionId": sid,
                        "status": if cancelled { "cancelled" } else { status },
                        "aborted": cancelled,
                        "model": ctx.endpoint.model,
                        "text": text
                    })
                );
                let _ = tx.send(done_frame).await;
                st.replay_log().push(
                    "session_turn_completed",
                    json!({ "sessionId": sid }).to_string(),
                );
            }
            Err(e) => {
                let terminal = if turn.is_cancelled() {
                    TerminalStatus::Cancelled
                } else {
                    TerminalStatus::Failed
                };
                let _ = turn.finish(terminal);
                st.errors_total.fetch_add(1, Ordering::Relaxed);
                let err_frame = format!(
                    "event: error\ndata: {}\n\n",
                    json!({ "sessionId": sid, "error": e })
                );
                let _ = tx.send(err_frame).await;
            }
        }
    });

    let stream = futures_util::stream::unfold(rx, |mut rx| async move {
        rx.recv().await.map(|chunk| {
            (
                Ok::<_, std::convert::Infallible>(Frame::data(Bytes::from(chunk))),
                rx,
            )
        })
    });
    Response::builder()
        .status(StatusCode::OK)
        .header("Content-Type", "text/event-stream")
        .header("Cache-Control", "no-cache")
        .body(StreamBody::new(stream).boxed())
        .unwrap_or_else(|e| {
            json_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({ "error": format!("failed to build SSE response: {e}") }),
            )
        })
}

pub async fn open_run_sse_stream(state: Arc<ServerState>, run_id: &str) -> Option<BoxBody> {
    let rx = state.event_tx.subscribe();
    let target = run_id.to_string();
    let rec = state.runs.lock().await.get(&target).cloned()?;
    Some(async_stream_sse(state, rec, target, rx))
}

fn async_stream_sse(
    state: Arc<ServerState>,
    initial: TeamRunRecord,
    target_run: String,
    rx: broadcast::Receiver<String>,
) -> BoxBody {
    let stream = futures_util::stream::unfold(
        (Some(initial), Some(rx)),
        move |(init_opt, rx_opt)| {
            let target = target_run.clone();
            let st = Arc::clone(&state);
            async move {
                if let Some(rec) = init_opt {
                    let chunk = format!("data: {}\n\n", json!(rec));
                    let done = matches!(rec.status.as_str(), "completed" | "failed" | "cancelled");
                    let next_rx = if done { None } else { rx_opt };
                    return Some((
                        Ok::<_, std::convert::Infallible>(Frame::data(Bytes::from(chunk))),
                        (None, next_rx),
                    ));
                }
                let mut r = rx_opt?;
                loop {
                    match r.recv().await {
                        Ok(msg) => {
                            if let Ok(v) = serde_json::from_str::<Value>(&msg) {
                                let matches = v
                                    .get("runId")
                                    .and_then(|r| r.as_str())
                                    .is_some_and(|s| s == target);
                                if matches {
                                    let done =
                                        v.get("status").and_then(|s| s.as_str()).is_some_and(
                                            |st| matches!(st, "completed" | "failed" | "cancelled"),
                                        );
                                    let chunk = format!("data: {msg}\n\n");
                                    let next_rx = if done { None } else { Some(r) };
                                    return Some((
                                        Ok(Frame::data(Bytes::from(chunk))),
                                        (None, next_rx),
                                    ));
                                }
                            }
                        }
                        Err(broadcast::error::RecvError::Lagged(skipped)) => {
                            let latest = st.runs.lock().await.get(&target).cloned();
                            let done = latest.as_ref().is_none_or(|rec| {
                                matches!(rec.status.as_str(), "completed" | "failed" | "cancelled")
                            });
                            let payload = json!({
                                "type": "run.resync",
                                "runId": target,
                                "skipped": skipped,
                                "status": latest.as_ref().map(|rec| rec.status.as_str()).unwrap_or("unknown"),
                                "run": latest,
                            });
                            let chunk = format!("event: resync\ndata: {payload}\n\n");
                            let next_rx = if done { None } else { Some(r) };
                            return Some((Ok(Frame::data(Bytes::from(chunk))), (None, next_rx)));
                        }
                        Err(broadcast::error::RecvError::Closed) => return None,
                    }
                }
            }
        },
    );
    StreamBody::new(stream).boxed()
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub struct ServerCliOptions {
    pub host: String,
    pub port: u16,
    pub allow_remote: bool,
    pub flags: Flags,
}

pub fn parse_server_cli_options(
    flags: &Flags,
    argv: &[String],
) -> Result<ServerCliOptions, String> {
    let mut port: u16 = std::env::var("CHAMP_SERVER_PORT")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(3148);
    let mut host = "127.0.0.1".to_string();
    let mut allow_remote = std::env::var("CHAMP_ALLOW_UNENCRYPTED_REMOTE")
        .ok()
        .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
    let mut effective_flags = flags.clone();

    fn take_opt_val<'a>(argv: &'a [String], i: &mut usize, flag: &str) -> Result<&'a str, String> {
        if *i + 1 >= argv.len() {
            return Err(format!("missing value for {flag}"));
        }
        *i += 2;
        Ok(argv[*i - 1].as_str())
    }

    fn validate_profile(profile: &str) -> Result<String, String> {
        let p = profile.trim();
        if !matches!(p, "read-only" | "supervised" | "autonomous") {
            return Err(format!(
                "invalid --permission-profile '{p}' (expected read-only, supervised, or autonomous)"
            ));
        }
        Ok(p.to_string())
    }

    // Locate `"server"` while honoring leading `"champ"` / global flags (e.g. `--cwd /dir server ...`).
    let mut i = if argv.first().is_some_and(|s| s == "champ") {
        1
    } else {
        0
    };
    let mut seen_server = false;
    while i < argv.len() && !seen_server {
        let arg = argv[i].as_str();
        match arg {
            "server" => {
                seen_server = true;
                i += 1;
            }
            "--cwd" => {
                let _ = take_opt_val(argv, &mut i, "--cwd")?;
            }
            _ if arg.starts_with("--cwd=") => {
                let val = arg.trim_start_matches("--cwd=").trim();
                if val.is_empty() {
                    return Err("missing value for --cwd".into());
                }
                i += 1;
            }
            "-y" | "--yes" => {
                effective_flags.yes = true;
                i += 1;
            }
            "--permission-profile" => {
                let val = take_opt_val(argv, &mut i, "--permission-profile")?;
                effective_flags.permission_profile = Some(validate_profile(val)?);
            }
            _ if arg.starts_with("--permission-profile=") => {
                let val = arg.trim_start_matches("--permission-profile=");
                effective_flags.permission_profile = Some(validate_profile(val)?);
                i += 1;
            }
            other => return Err(format!("unknown server option: {other}")),
        }
    }

    while i < argv.len() {
        let arg = argv[i].as_str();
        match arg {
            "--port" => {
                let val = take_opt_val(argv, &mut i, "--port")?;
                port = val
                    .parse::<u16>()
                    .map_err(|e| format!("invalid --port '{val}': {e}"))?;
            }
            _ if arg.starts_with("--port=") => {
                let val = arg.trim_start_matches("--port=").trim();
                port = val
                    .parse::<u16>()
                    .map_err(|e| format!("invalid --port '{val}': {e}"))?;
                i += 1;
            }
            "--host" => {
                let val = take_opt_val(argv, &mut i, "--host")?.trim();
                if val.is_empty() {
                    return Err("missing value for --host".into());
                }
                host = val.to_string();
            }
            _ if arg.starts_with("--host=") => {
                let val = arg.trim_start_matches("--host=").trim();
                if val.is_empty() {
                    return Err("missing value for --host".into());
                }
                host = val.to_string();
                i += 1;
            }
            "--allow-remote" => {
                allow_remote = true;
                i += 1;
            }
            "-y" | "--yes" => {
                effective_flags.yes = true;
                i += 1;
            }
            "--permission-profile" => {
                let val = take_opt_val(argv, &mut i, "--permission-profile")?;
                effective_flags.permission_profile = Some(validate_profile(val)?);
            }
            _ if arg.starts_with("--permission-profile=") => {
                let val = arg.trim_start_matches("--permission-profile=");
                effective_flags.permission_profile = Some(validate_profile(val)?);
                i += 1;
            }
            "--model" => {
                let val = take_opt_val(argv, &mut i, "--model")?;
                effective_flags.model = Some(val.to_string());
            }
            _ if arg.starts_with("--model=") => {
                effective_flags.model = Some(arg.trim_start_matches("--model=").to_string());
                i += 1;
            }
            "--provider" => {
                let val = take_opt_val(argv, &mut i, "--provider")?;
                effective_flags.provider = Some(val.to_string());
            }
            _ if arg.starts_with("--provider=") => {
                effective_flags.provider = Some(arg.trim_start_matches("--provider=").to_string());
                i += 1;
            }
            "--base-url" => {
                let val = take_opt_val(argv, &mut i, "--base-url")?;
                effective_flags.base_url = Some(val.to_string());
            }
            _ if arg.starts_with("--base-url=") => {
                effective_flags.base_url = Some(arg.trim_start_matches("--base-url=").to_string());
                i += 1;
            }
            "--api-key" => {
                let val = take_opt_val(argv, &mut i, "--api-key")?;
                effective_flags.api_key = Some(val.to_string());
            }
            _ if arg.starts_with("--api-key=") => {
                effective_flags.api_key = Some(arg.trim_start_matches("--api-key=").to_string());
                i += 1;
            }
            "--max-iter" => {
                let val = take_opt_val(argv, &mut i, "--max-iter")?;
                let parsed = val
                    .parse::<u32>()
                    .map_err(|e| format!("invalid --max-iter '{val}': {e}"))?;
                effective_flags.max_iterations = Some(parsed);
            }
            _ if arg.starts_with("--max-iter=") => {
                let val = arg.trim_start_matches("--max-iter=").trim();
                let parsed = val
                    .parse::<u32>()
                    .map_err(|e| format!("invalid --max-iter '{val}': {e}"))?;
                effective_flags.max_iterations = Some(parsed);
                i += 1;
            }
            "--cwd" => {
                let _ = take_opt_val(argv, &mut i, "--cwd")?;
            }
            _ if arg.starts_with("--cwd=") => {
                let val = arg.trim_start_matches("--cwd=").trim();
                if val.is_empty() {
                    return Err("missing value for --cwd".into());
                }
                i += 1;
            }
            other => return Err(format!("unknown server option: {other}")),
        }
    }
    Ok(ServerCliOptions {
        host,
        port,
        allow_remote,
        flags: effective_flags,
    })
}

pub async fn resolve_bind_addr(
    host: &str,
    port: u16,
    allow_remote: bool,
) -> crate::error::ChampResult<SocketAddr> {
    use crate::error::ChampError;
    let trimmed = host.trim();
    let bare = trimmed
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(trimmed);
    if bare.is_empty() {
        return Err(ChampError::validation("host", "bind host cannot be empty"));
    }
    let addrs: Vec<SocketAddr> = if let Ok(ip) = bare.parse::<std::net::IpAddr>() {
        vec![SocketAddr::new(ip, port)]
    } else {
        match tokio::net::lookup_host((bare, port)).await {
            Ok(iter) => iter.collect(),
            Err(_) if bare.eq_ignore_ascii_case("localhost") => {
                vec![SocketAddr::new(
                    std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST),
                    port,
                )]
            }
            Err(e) => {
                return Err(ChampError::validation(
                    "host",
                    format!("invalid bind address {host}:{port}: {e}"),
                ))
            }
        }
    };
    if addrs.is_empty() {
        return Err(ChampError::validation(
            "host",
            format!("bind address {host}:{port} resolved to no addresses"),
        ));
    }
    let chosen = addrs
        .iter()
        .copied()
        .find(|a| a.is_ipv4() && a.ip().is_loopback())
        .or_else(|| addrs.iter().copied().find(|a| a.ip().is_loopback()))
        .unwrap_or(addrs[0]);
    if !chosen.ip().is_loopback() && !allow_remote {
        return Err(ChampError::policy_denied(
            Some("remote-bind".into()),
            format!(
                "refusing cleartext bind on non-loopback {chosen} without CHAMP_ALLOW_UNENCRYPTED_REMOTE=1"
            ),
        ));
    }
    Ok(chosen)
}

pub async fn serve_http_connection<S>(
    stream: S,
    state: Arc<ServerState>,
    header_timeout: Duration,
    write_timeout: Duration,
) where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let timed = TimeoutWriteIo::new(stream, write_timeout);
    let io = TokioIo::new(timed);
    let svc = service_fn(move |req| handle_http_request(Arc::clone(&state), req));
    let _ = http1::Builder::new()
        .timer(TokioTimer::new())
        .header_read_timeout(header_timeout)
        .max_buf_size(64 * 1024)
        .serve_connection(io, svc)
        .await;
}

pub fn run_server_cli(workspace: &Path, flags: &Flags, argv: &[String]) -> i32 {
    let opts = match parse_server_cli_options(flags, argv) {
        Ok(o) => o,
        Err(e) => {
            eprintln!("champ server: {e}");
            return 2;
        }
    };

    let token = match load_or_create_token() {
        Ok(t) => t,
        Err(e) => {
            eprintln!("champ server: failed to initialize token: {e}");
            return 1;
        }
    };

    crate::runtime::block_on(async move {
        let addr = match resolve_bind_addr(&opts.host, opts.port, opts.allow_remote).await {
            Ok(a) => a,
            Err(e) => {
                eprintln!("champ server: {e}");
                return e.exit_code();
            }
        };
        let listener = match TcpListener::bind(addr).await {
            Ok(l) => l,
            Err(e) => {
                eprintln!("champ server: bind failed on {addr}: {e}");
                return 1;
            }
        };
        let state = Arc::new(ServerState::new(workspace, &opts.flags, token));
        let conn_sem = Arc::new(Semaphore::new(MAX_HTTP_CONNECTIONS));
        println!("Champ server listening on http://{addr}");
        println!("Bearer token file: {}", token_path().display());
        loop {
            tokio::select! {
                _ = tokio::signal::ctrl_c() => {
                    println!("\nShutting down Champ server...");
                    break;
                }
                accepted = listener.accept() => {
                    let Ok((stream, _)) = accepted else { continue };
                    let Ok(permit) = conn_sem.clone().try_acquire_owned() else {
                        drop(stream);
                        continue;
                    };
                    let st = Arc::clone(&state);
                    tokio::spawn(async move {
                        let _permit = permit;
                        serve_http_connection(
                            stream,
                            st,
                            HTTP_HEADER_READ_TIMEOUT,
                            HTTP_WRITE_TIMEOUT,
                        )
                        .await;
                    });
                }
            }
        }
        0
    })
}

pub fn run_connect_cli(argv: &[String]) -> i32 {
    let mut url: Option<String> = None;
    let mut token: Option<String> = None;
    let mut session = "remote-default".to_string();
    let mut prompt_parts = Vec::new();
    let mut i = 1usize;
    while i < argv.len() {
        match argv[i].as_str() {
            "--token" if i + 1 < argv.len() => {
                token = Some(argv[i + 1].clone());
                i += 2;
            }
            "--session" if i + 1 < argv.len() => {
                session = argv[i + 1].clone();
                i += 2;
            }
            arg if url.is_none() && (arg.starts_with("http://") || arg.starts_with("https://")) => {
                url = Some(arg.trim_end_matches('/').to_string());
                i += 1;
            }
            other => {
                prompt_parts.push(other.to_string());
                i += 1;
            }
        }
    }
    let Some(base_url) = url else {
        eprintln!(
            "usage: champ connect <http://host:port> [--token <tok>] [--session <id>] [prompt]"
        );
        return 2;
    };
    let tok = token
        .or_else(|| std::env::var("CHAMP_SERVER_TOKEN").ok())
        .or_else(|| {
            fs::read_to_string(token_path())
                .ok()
                .map(|s| s.trim().to_string())
        })
        .unwrap_or_default();
    if tok.is_empty() {
        eprintln!("error: no bearer token found (--token, CHAMP_SERVER_TOKEN, or ~/.champ/server-token.txt)");
        return 1;
    }

    let rt = crate::runtime::shared_handle();
    let client = match crate::tls::apply_tls_and_proxy(
        Client::builder().timeout(Duration::from_secs(120)),
    )
    .and_then(|b| b.build().map_err(|e| e.to_string()))
    {
        Ok(c) => c,
        Err(e) => {
            eprintln!("error: HTTP client TLS/proxy initialization failed: {e}");
            return 1;
        }
    };

    let health = rt.block_on(
        client
            .get(format!("{base_url}/health"))
            .bearer_auth(&tok)
            .send(),
    );
    match health {
        Ok(r) if r.status().is_success() => {}
        Ok(r) => {
            eprintln!("error: remote server returned HTTP {}", r.status());
            return 1;
        }
        Err(e) => {
            eprintln!("error: failed to connect to {base_url}: {e}");
            return 1;
        }
    }

    if !prompt_parts.is_empty() {
        let prompt = prompt_parts.join(" ");
        let resp = rt.block_on(
            client
                .post(format!("{base_url}/v1/sessions/{session}/prompt"))
                .bearer_auth(&tok)
                .json(&json!({ "text": prompt }))
                .send(),
        );
        return match resp {
            Ok(r) if r.status().is_success() => {
                let val: Value = rt.block_on(r.json()).unwrap_or_default();
                println!("{}", val.get("text").and_then(|v| v.as_str()).unwrap_or(""));
                0
            }
            Ok(r) => {
                eprintln!("remote error HTTP {}", r.status());
                1
            }
            Err(e) => {
                eprintln!("remote error: {e}");
                1
            }
        };
    }

    println!("Connected to {base_url} (session={session}). Type /exit to disconnect.");
    let stdin = io::stdin();
    for line in stdin.lock().lines().map_while(Result::ok) {
        let t = line.trim();
        if t.is_empty() {
            continue;
        }
        if t == "/exit" || t == "/quit" {
            break;
        }
        let resp = rt.block_on(
            client
                .post(format!("{base_url}/v1/sessions/{session}/prompt"))
                .bearer_auth(&tok)
                .json(&json!({ "text": t }))
                .send(),
        );
        match resp {
            Ok(r) if r.status().is_success() => {
                let val: Value = rt.block_on(r.json()).unwrap_or_default();
                println!("{}", val.get("text").and_then(|v| v.as_str()).unwrap_or(""));
            }
            Ok(r) => eprintln!("remote error HTTP {}", r.status()),
            Err(e) => eprintln!("remote error: {e}"),
        }
        print!("remote> ");
        let _ = io::stdout().flush();
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TemporaryHome {
        path: PathBuf,
        original_home: Option<std::ffi::OsString>,
    }

    impl TemporaryHome {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!(
                "champ-server-test-home-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            fs::create_dir_all(&path).unwrap();
            let original_home = std::env::var_os("HOME");
            std::env::set_var("HOME", &path);
            Self {
                path,
                original_home,
            }
        }
    }

    impl Drop for TemporaryHome {
        fn drop(&mut self) {
            if let Some(home) = self.original_home.take() {
                std::env::set_var("HOME", home);
            } else {
                std::env::remove_var("HOME");
            }
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    #[tokio::test]
    async fn http_server_enforces_bearer_auth_and_serves_health_metrics_models() {
        let ws = std::env::temp_dir().join(format!("champ-srv-{}", std::process::id()));
        let _ = fs::remove_dir_all(&ws);
        fs::create_dir_all(&ws).unwrap();

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = Arc::new(ServerState::new(
            &ws,
            &Flags::default(),
            "secret-tok-123".into(),
        ));
        let st_bg = Arc::clone(&state);
        let task = tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                let io = TokioIo::new(stream);
                let st = Arc::clone(&st_bg);
                tokio::spawn(async move {
                    let svc = service_fn(move |req| handle_http_request(Arc::clone(&st), req));
                    let _ = http1::Builder::new().serve_connection(io, svc).await;
                });
            }
        });

        let client = Client::new();
        let unauth = client
            .get(format!("http://{addr}/health"))
            .send()
            .await
            .unwrap();
        assert_eq!(unauth.status(), reqwest::StatusCode::UNAUTHORIZED);

        let ok = client
            .get(format!("http://{addr}/health"))
            .bearer_auth("secret-tok-123")
            .send()
            .await
            .unwrap();
        assert_eq!(ok.status(), reqwest::StatusCode::OK);
        let body: Value = ok.json().await.unwrap();
        assert_eq!(body["ok"], true);

        let metrics = client
            .get(format!("http://{addr}/metrics"))
            .bearer_auth("secret-tok-123")
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
        assert!(metrics.contains("champ_http_requests_total"));
        assert!(metrics.contains("champ_prompt_tokens_total"));
        assert!(metrics.contains("champ_completion_tokens_total"));
        assert!(metrics.contains("champ_tokens_total"));

        task.abort();
        let _ = fs::remove_dir_all(&ws);
    }

    #[tokio::test]
    #[allow(clippy::await_holding_lock)]
    async fn http_server_audit_reads_sshfs_redirected_state_with_record_and_byte_bounds() {
        let _env_lock = crate::security::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let home = TemporaryHome::new();
        let mount_id = format!(
            "server-audit-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        let ws = home.path.join(".champ").join("mounts").join(&mount_id);
        fs::create_dir_all(&ws).unwrap();
        let expected_state = home
            .path
            .join(".champ")
            .join("remote-state")
            .join(&mount_id);
        let effective_state = crate::remote_ssh::effective_local_state_dir(&ws);
        assert_eq!(effective_state, expected_state);
        let audit_path = crate::audit_log::canonical_audit_path(&ws);
        assert_eq!(
            audit_path,
            expected_state.join(".champ").join("audit.jsonl")
        );
        fs::create_dir_all(audit_path.parent().unwrap()).unwrap();

        let small_lines = (0..MAX_HTTP_AUDIT_EVENTS + 10)
            .map(|idx| json!({ "event": idx }).to_string())
            .collect::<Vec<_>>();
        fs::write(&audit_path, format!("{}\n", small_lines.join("\n"))).unwrap();

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = Arc::new(ServerState::new(
            &ws,
            &Flags::default(),
            "audit-token".into(),
        ));
        let st_bg = Arc::clone(&state);
        let task = tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                let io = TokioIo::new(stream);
                let st = Arc::clone(&st_bg);
                tokio::spawn(async move {
                    let svc = service_fn(move |req| handle_http_request(Arc::clone(&st), req));
                    let _ = http1::Builder::new().serve_connection(io, svc).await;
                });
            }
        });

        let client = Client::new();
        let response = client
            .get(format!("http://{addr}/v1/audit"))
            .bearer_auth("audit-token")
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), reqwest::StatusCode::OK);
        let body: Value = response.json().await.unwrap();
        let events = body["events"].as_array().unwrap();
        assert_eq!(events.len(), MAX_HTTP_AUDIT_EVENTS);
        assert_eq!(events[0]["event"], MAX_HTTP_AUDIT_EVENTS + 9);
        assert!(!ws.join(".champ").join("audit.jsonl").exists());

        let large_lines = (0..MAX_HTTP_AUDIT_EVENTS + 10)
            .map(|idx| json!({ "event": idx, "detail": "x".repeat(6 * 1024) }).to_string())
            .collect::<Vec<_>>();
        fs::write(&audit_path, format!("{}\n", large_lines.join("\n"))).unwrap();
        let response = client
            .get(format!("http://{addr}/v1/audit"))
            .bearer_auth("audit-token")
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), reqwest::StatusCode::OK);
        let body: Value = response.json().await.unwrap();
        let events = body["events"].as_array().unwrap();
        let returned_event_bytes = events
            .iter()
            .map(|event| serde_json::to_vec(event).unwrap().len())
            .sum::<usize>();
        assert!(events.len() <= MAX_HTTP_AUDIT_EVENTS);
        assert!(returned_event_bytes <= MAX_HTTP_AUDIT_BYTES);
        assert_eq!(
            events.first().and_then(|event| event["event"].as_u64()),
            Some((MAX_HTTP_AUDIT_EVENTS + 9) as u64)
        );
        assert!(!ws.join(".champ").join("audit.jsonl").exists());

        task.abort();
    }

    #[tokio::test]
    async fn http_server_enforces_413_limit_auth_schemes_and_concurrent_sessions() {
        let ws = std::env::temp_dir().join(format!("champ-srv-conc-{}", std::process::id()));
        let _ = fs::remove_dir_all(&ws);
        fs::create_dir_all(&ws).unwrap();

        let llm_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let llm_addr = llm_listener.local_addr().unwrap();
        let llm_srv = tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = llm_listener.accept().await else {
                    break;
                };
                let io = TokioIo::new(stream);
                tokio::spawn(async move {
                    let svc = service_fn(|_req: Request<hyper::body::Incoming>| async move {
                        let body = json!({
                            "choices": [{ "finish_reason": "stop", "message": { "role": "assistant", "content": "ok-conc" } }]
                        })
                        .to_string();
                        Ok::<_, std::convert::Infallible>(
                            Response::builder()
                                .status(StatusCode::OK)
                                .header("Content-Type", "application/json")
                                .body(Full::new(Bytes::from(body)))
                                .unwrap(),
                        )
                    });
                    let _ = http1::Builder::new().serve_connection(io, svc).await;
                });
            }
        });

        let flags = Flags {
            base_url: Some(format!("http://{llm_addr}")),
            model: Some("llama3.2".into()),
            yes: true,
            ..Flags::default()
        };

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = Arc::new(ServerState::new(&ws, &flags, "tok-conc-999".into()));
        let st_bg = Arc::clone(&state);
        let task = tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                let io = TokioIo::new(stream);
                let st = Arc::clone(&st_bg);
                tokio::spawn(async move {
                    let svc = service_fn(move |req| handle_http_request(Arc::clone(&st), req));
                    let _ = http1::Builder::new().serve_connection(io, svc).await;
                });
            }
        });

        let client = Client::new();
        // Wrong auth scheme and wrong token must 401
        let r_basic = client
            .get(format!("http://{addr}/health"))
            .header("Authorization", "Basic tok-conc-999")
            .send()
            .await
            .unwrap();
        assert_eq!(r_basic.status(), reqwest::StatusCode::UNAUTHORIZED);
        let r_bad = client
            .get(format!("http://{addr}/health"))
            .bearer_auth("wrong-tok")
            .send()
            .await
            .unwrap();
        assert_eq!(r_bad.status(), reqwest::StatusCode::UNAUTHORIZED);

        // Oversized payload (> 2 MiB) must return 413 PAYLOAD_TOO_LARGE
        let big_payload = format!(r#"{{"message":"{}"}}"#, "a".repeat(MAX_HTTP_BODY + 256));
        let r_413 = client
            .post(format!("http://{addr}/chat"))
            .bearer_auth("tok-conc-999")
            .header("Content-Type", "application/json")
            .body(big_payload)
            .send()
            .await
            .unwrap();
        assert_eq!(r_413.status(), reqwest::StatusCode::PAYLOAD_TOO_LARGE);

        // 4 concurrent sessions executing /chat simultaneously
        let futs = (0..4).map(|i| {
            let c = client.clone();
            async move {
                let res = c
                    .post(format!("http://{addr}/chat"))
                    .bearer_auth("tok-conc-999")
                    .json(
                        &json!({ "message": format!("hi {i}"), "sessionId": format!("sess-{i}") }),
                    )
                    .send()
                    .await
                    .unwrap();
                assert_eq!(res.status(), reqwest::StatusCode::OK);
                let v: Value = res.json().await.unwrap();
                assert_eq!(v["ok"], true);
                assert_eq!(v["text"], "ok-conc");
            }
        });
        futures_util::future::join_all(futs).await;

        task.abort();
        llm_srv.abort();
        let _ = fs::remove_dir_all(&ws);
    }

    #[tokio::test]
    async fn server_session_lifecycle_abort_and_delete_close_cleanly() {
        let ws = std::env::temp_dir().join(format!("champ-srv-lc-{}", std::process::id()));
        let _ = fs::remove_dir_all(&ws);
        fs::create_dir_all(&ws).unwrap();

        let flags = Flags {
            base_url: Some("http://127.0.0.1:9".into()),
            model: Some("llama3.2".into()),
            yes: true,
            ..Flags::default()
        };
        let state = Arc::new(ServerState::new(&ws, &flags, "tok-lc-1".into()));
        let slot = state.get_or_create_session("lc-sess-1").await.unwrap();
        assert_eq!(slot.lifecycle.session_id().as_deref(), Some("lc-sess-1"));
        assert!(!slot.lifecycle.is_busy());
        assert!(!slot.lifecycle.is_closed());

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let st_bg = Arc::clone(&state);
        let task = tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                let io = TokioIo::new(stream);
                let st = Arc::clone(&st_bg);
                tokio::spawn(async move {
                    let svc = service_fn(move |req| handle_http_request(Arc::clone(&st), req));
                    let _ = http1::Builder::new().serve_connection(io, svc).await;
                });
            }
        });

        let client = Client::new();
        // Start a simulated active turn, abort it via HTTP endpoint, verify cancel propagation
        let turn = slot.lifecycle.begin_turn().unwrap();
        let abort_res = client
            .post(format!("http://{addr}/v1/sessions/lc-sess-1/abort"))
            .bearer_auth("tok-lc-1")
            .send()
            .await
            .unwrap();
        assert_eq!(abort_res.status(), reqwest::StatusCode::OK);
        assert!(turn.is_cancelled());
        assert_eq!(
            turn.finish(TerminalStatus::Completed),
            TerminalStatus::Cancelled
        );
        assert!(!slot.lifecycle.is_busy());

        // DELETE /v1/sessions/:id closes the lifecycle and removes the slot
        let del_res = client
            .delete(format!("http://{addr}/v1/sessions/lc-sess-1"))
            .bearer_auth("tok-lc-1")
            .send()
            .await
            .unwrap();
        assert_eq!(del_res.status(), reqwest::StatusCode::OK);
        assert!(slot.lifecycle.is_closed());
        assert_eq!(
            slot.lifecycle.last_terminal_status(),
            Some(TerminalStatus::Closed)
        );
        assert!(!state.has_session("lc-sess-1").await);

        task.abort();
        let _ = fs::remove_dir_all(&ws);
    }

    #[tokio::test]
    async fn tools_cache_sse_prompt_chat_lease_and_remote_approval_work() {
        let ws = std::env::temp_dir().join(format!("champ-srv-p2-{}", std::process::id()));
        let _ = fs::remove_dir_all(&ws);
        fs::create_dir_all(&ws).unwrap();

        // Mock OpenAI chat completions server streaming one delta.
        let mock_llm = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let llm_addr = mock_llm.local_addr().unwrap();
        let llm_srv = tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = mock_llm.accept().await else {
                    break;
                };
                let io = TokioIo::new(stream);
                tokio::spawn(async move {
                    let svc = service_fn(|_req: Request<Incoming>| async move {
                        let sse = concat!(
                            "data: {\"id\":\"c1\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"hello \"},\"finish_reason\":null}]}\n\n",
                            "data: {\"id\":\"c1\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"stream\"},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":10,\"completion_tokens\":2,\"total_tokens\":12}}\n\n",
                            "data: [DONE]\n\n"
                        );
                        Ok::<_, std::convert::Infallible>(
                            Response::builder()
                                .status(StatusCode::OK)
                                .header("Content-Type", "text/event-stream")
                                .body(Full::new(Bytes::from_static(sse.as_bytes())))
                                .unwrap(),
                        )
                    });
                    let _ = http1::Builder::new().serve_connection(io, svc).await;
                });
            }
        });

        let flags = Flags {
            base_url: Some(format!("http://{llm_addr}/v1")),
            model: Some("gpt-4o-mini".into()),
            yes: true,
            ..Flags::default()
        };
        let state = Arc::new(ServerState::new(&ws, &flags, "tok-p2".into()));

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let st_bg = Arc::clone(&state);
        let srv = tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                let io = TokioIo::new(stream);
                let st = Arc::clone(&st_bg);
                tokio::spawn(async move {
                    let svc = service_fn(move |req| handle_http_request(Arc::clone(&st), req));
                    let _ = http1::Builder::new().serve_connection(io, svc).await;
                });
            }
        });

        let client = Client::new();

        // 1. GET /v1/tools populates and reuses MCP tools cache.
        let r1 = client
            .get(format!("http://{addr}/v1/tools"))
            .bearer_auth("tok-p2")
            .send()
            .await
            .unwrap();
        assert_eq!(r1.status(), reqwest::StatusCode::OK);
        assert!(state.mcp_tools_cache.lock().await.is_some());
        let r2 = client
            .get(format!("http://{addr}/v1/tools"))
            .bearer_auth("tok-p2")
            .send()
            .await
            .unwrap();
        assert_eq!(r2.status(), reqwest::StatusCode::OK);

        // 2. POST /v1/sessions/{id}/prompt with Accept: text/event-stream emits live deltas + turn.done.
        let sse_resp = client
            .post(format!("http://{addr}/v1/sessions/sse-sess/prompt"))
            .bearer_auth("tok-p2")
            .header("Accept", "text/event-stream")
            .json(&json!({ "text": "say hello" }))
            .send()
            .await
            .unwrap();
        assert_eq!(sse_resp.status(), reqwest::StatusCode::OK);
        let body = sse_resp.text().await.unwrap();
        assert!(body.contains("event: message.delta"), "got:\n{body}");
        assert!(body.contains("event: usage"), "got:\n{body}");
        assert!(body.contains("event: turn.done"), "got:\n{body}");
        assert!(body.contains("hello stream"), "got:\n{body}");

        // 3. POST /chat enforces SessionLeaseRegistry (returns 409 when lease held).
        let held = state
            .leases()
            .try_acquire("leased-sess", "test-holder")
            .expect("acquire lease");
        let conflict = client
            .post(format!("http://{addr}/chat"))
            .bearer_auth("tok-p2")
            .json(&json!({ "sessionId": "leased-sess", "message": "hi" }))
            .send()
            .await
            .unwrap();
        assert_eq!(conflict.status(), reqwest::StatusCode::CONFLICT);
        drop(held);

        // 4. POST /v1/sessions/{id}/approve resolves a pending supervised approval.
        let slot = state.get_or_create_session("approve-sess").await.unwrap();
        let _turn = slot.lifecycle.begin_turn().unwrap();
        let handle = slot.lifecycle.register_approval(Some("edit_file")).unwrap();
        let app_resp = client
            .post(format!("http://{addr}/v1/sessions/approve-sess/approve"))
            .bearer_auth("tok-p2")
            .json(&json!({ "approvalId": handle.token, "approved": true }))
            .send()
            .await
            .unwrap();
        assert_eq!(app_resp.status(), reqwest::StatusCode::OK);
        assert!(handle.wait_blocking(&slot.lifecycle, Duration::from_millis(50)));

        srv.abort();
        llm_srv.abort();
        let _ = fs::remove_dir_all(&ws);
    }
}
