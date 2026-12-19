//! Enterprise HTTP/SSE server (`champ server`) and remote client (`champ connect`).

use std::collections::HashMap;
use std::fs;
use std::io::{self, BufRead, Write as IoWrite};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use bytes::Bytes;
use http_body_util::{BodyExt, Full, StreamBody};
use hyper::body::{Frame, Incoming};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::net::TcpListener;
use tokio::sync::{broadcast, Mutex};

use crate::agent::llm::list_configured_models;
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
    abort: Arc<AtomicBool>,
}

pub struct ServerState {
    workspace: PathBuf,
    flags: Flags,
    token: String,
    sessions: Mutex<HashMap<String, Arc<SessionSlot>>>,
    runs: Mutex<HashMap<String, TeamRunRecord>>,
    run_aborts: Mutex<HashMap<String, Arc<AtomicBool>>>,
    run_seq: AtomicU64,
    requests_total: AtomicU64,
    turns_total: AtomicU64,
    errors_total: AtomicU64,
    event_tx: broadcast::Sender<String>,
}

impl ServerState {
    pub fn new(workspace: &Path, flags: &Flags, token: String) -> Self {
        let (event_tx, _) = broadcast::channel(128);
        Self {
            workspace: workspace.to_path_buf(),
            flags: flags.clone(),
            token,
            sessions: Mutex::new(HashMap::new()),
            runs: Mutex::new(HashMap::new()),
            run_aborts: Mutex::new(HashMap::new()),
            run_seq: AtomicU64::new(0),
            requests_total: AtomicU64::new(0),
            turns_total: AtomicU64::new(0),
            errors_total: AtomicU64::new(0),
            event_tx,
        }
    }

    async fn get_or_create_session(&self, id: &str) -> Result<Arc<SessionSlot>, String> {
        {
            let guard = self.sessions.lock().await;
            if let Some(s) = guard.get(id) {
                return Ok(Arc::clone(s));
            }
            if guard.len() >= MAX_SERVER_SESSIONS {
                return Err("server session limit reached".into());
            }
        }
        let ep = agent::resolve_flags_endpoint(&self.flags)?;
        let ro = agent::permission_read_only(&self.flags);
        let auto = self.flags.yes || self.flags.permission_profile.as_deref() == Some("autonomous");
        let mut ctx = AgentRuntimeContext::new(&self.workspace, ep, ro, auto).await;
        if crate::session::is_valid_session_id(id) {
            let _ = ctx.load_session(id);
        }
        let new_slot = Arc::new(SessionSlot {
            ctx: Arc::new(Mutex::new(ctx)),
            abort: Arc::new(AtomicBool::new(false)),
        });
        let mut guard = self.sessions.lock().await;
        if let Some(existing) = guard.get(id) {
            return Ok(Arc::clone(existing));
        }
        if guard.len() >= MAX_SERVER_SESSIONS {
            return Err("server session limit reached".into());
        }
        guard.insert(id.to_string(), Arc::clone(&new_slot));
        Ok(new_slot)
    }
}

pub fn token_path() -> PathBuf {
    champ_home().join(".champ").join("server-token.txt")
}

pub fn load_or_create_token() -> Result<String, String> {
    if let Ok(t) = std::env::var("CHAMP_SERVER_TOKEN") {
        let trimmed = t.trim();
        if !trimmed.is_empty() {
            return Ok(trimmed.to_string());
        }
    }
    let path = token_path();
    if let Ok(meta) = fs::symlink_metadata(&path) {
        if meta.file_type().is_symlink() {
            return Err("refusing symlink server-token.txt".into());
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
    let tok = crate::security::random_hex(32);
    crate::security::write_atomic_secure(&path, format!("{tok}\n").as_bytes(), true)?;
    Ok(tok)
}

const MAX_HTTP_BODY: usize = 2 * 1024 * 1024;
const MAX_SERVER_SESSIONS: usize = 128;
const MAX_SERVER_RUNS: usize = 200;

enum BodyReadErr {
    TooLarge,
    BadRequest(String),
}

impl BodyReadErr {
    fn into_response(self) -> Response<BoxBody> {
        match self {
            Self::TooLarge => json_response(
                StatusCode::PAYLOAD_TOO_LARGE,
                json!({ "error": format!("request body exceeds {MAX_HTTP_BODY} bytes") }),
            ),
            Self::BadRequest(msg) => json_response(StatusCode::BAD_REQUEST, json!({ "error": msg })),
        }
    }
}

fn json_response(status: StatusCode, body: Value) -> Response<BoxBody> {
    let bytes = Bytes::from(body.to_string());
    Response::builder()
        .status(status)
        .header("Content-Type", "application/json")
        .body(Full::new(bytes).boxed())
        .unwrap()
}

fn text_response(status: StatusCode, content_type: &str, body: String) -> Response<BoxBody> {
    Response::builder()
        .status(status)
        .header("Content-Type", content_type)
        .body(Full::new(Bytes::from(body)).boxed())
        .unwrap()
}

async fn read_json_body(req: Request<Incoming>) -> Result<Value, BodyReadErr> {
    let limited = http_body_util::Limited::new(req.into_body(), MAX_HTTP_BODY);
    let bytes = match limited.collect().await {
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
        let body = format!(
            "# TYPE champ_http_requests_total counter\nchamp_http_requests_total {}\n\
             # TYPE champ_agent_turns_total counter\nchamp_agent_turns_total {}\n\
             # TYPE champ_agent_errors_total counter\nchamp_agent_errors_total {}\n\
             # TYPE champ_active_runs gauge\nchamp_active_runs {}\n",
            state.requests_total.load(Ordering::Relaxed),
            state.turns_total.load(Ordering::Relaxed),
            state.errors_total.load(Ordering::Relaxed),
            active_runs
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
        let tools = crate::agent::tools::tool_specs(ro, None);
        return Ok(json_response(StatusCode::OK, json!({ "tools": tools })));
    }

    if method == Method::GET && path == "/v1/audit" {
        let audit_path = state.workspace.join(".champ").join("audit.jsonl");
        let lines: Vec<Value> = fs::read_to_string(&audit_path)
            .unwrap_or_default()
            .lines()
            .rev()
            .take(50)
            .filter_map(|l| serde_json::from_str::<Value>(l).ok())
            .collect();
        return Ok(json_response(StatusCode::OK, json!({ "events": lines })));
    }

    if method == Method::GET && path == "/runs" {
        let mut runs: Vec<TeamRunRecord> = state.runs.lock().await.values().cloned().collect();
        runs.sort_by(|a, b| b.started_at.cmp(&a.started_at));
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
        let mut runs_guard = state.runs.lock().await;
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
        let _ = state.event_tx.send(
            json!({ "type": "run.started", "runId": run_id, "team": team }).to_string(),
        );

        let st = Arc::clone(&state);
        let rid = run_id.clone();
        let auto = state.flags.yes || state.flags.permission_profile.as_deref() == Some("autonomous");
        let force_ro = agent::permission_read_only(&state.flags);
        let abort = Arc::new(AtomicBool::new(false));
        state
            .run_aborts
            .lock()
            .await
            .insert(run_id.clone(), Arc::clone(&abort));
        tokio::spawn(async move {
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
                match res {
                    Ok((code, out, err)) if code == crate::team_runner::EXIT_OK => {
                        entry.status = "completed".into();
                        entry.output = Some(out);
                        let _ = err;
                    }
                    Ok((_, out, err)) => {
                        entry.status = if abort.load(Ordering::SeqCst) {
                            "cancelled".into()
                        } else {
                            "failed".into()
                        };
                        entry.error = Some(if !err.is_empty() { err } else { out });
                    }
                    Err(e) => {
                        entry.status = "failed".into();
                        entry.error = Some(e);
                    }
                }
                let _ = st.event_tx.send(
                    json!({ "type": "run.updated", "runId": rid, "status": entry.status })
                        .to_string(),
                );
            }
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
            let rx = state.event_tx.subscribe();
            let target = run_id.to_string();
            let initial = state.runs.lock().await.get(&target).cloned();
            let stream = async_stream_sse(initial, target, rx);
            return Ok(Response::builder()
                .status(StatusCode::OK)
                .header("Content-Type", "text/event-stream")
                .header("Cache-Control", "no-cache")
                .body(stream)
                .unwrap());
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
        return Ok(run_session_prompt(&state, &sid, &message, body.get("model").and_then(|v| v.as_str())).await);
    }

    if path.starts_with("/v1/sessions/") {
        let rest = path.trim_start_matches("/v1/sessions/");
        if let Some((sid, action)) = rest.split_once('/') {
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
                    let model = body.get("model").and_then(|v| v.as_str());
                    return Ok(run_session_prompt(&state, sid, &text, model).await);
                }
                (Method::POST, "abort") => {
                    if let Some(slot) = state.sessions.lock().await.get(sid).cloned() {
                        slot.abort.store(true, Ordering::SeqCst);
                        return Ok(json_response(StatusCode::OK, json!({ "aborted": true })));
                    }
                    return Ok(json_response(
                        StatusCode::NOT_FOUND,
                        json!({ "error": "session not found" }),
                    ));
                }
                _ => {}
            }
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
        Err(e) => {
            state.errors_total.fetch_add(1, Ordering::Relaxed);
            return json_response(StatusCode::INTERNAL_SERVER_ERROR, json!({ "error": e }));
        }
    };
    state.turns_total.fetch_add(1, Ordering::Relaxed);
    let mut ctx = slot.ctx.lock().await;
    slot.abort.store(false, Ordering::SeqCst);
    if let Some(m) = model_override {
        if let Err(e) = ctx.switch_model(m) {
            return json_response(StatusCode::BAD_REQUEST, json!({ "error": e }));
        }
    }
    let mut hooks = TurnHooks {
        abort: Some(Arc::clone(&slot.abort)),
        ..TurnHooks::default()
    };
    let mut jsonl = None;
    let max_iter = state.flags.max_iterations.unwrap_or(40);
    match agent::run_loop_with_ctx(
        &mut ctx,
        prompt,
        Some(session_id),
        max_iter,
        true,
        &mut hooks,
        &mut jsonl,
        Some(false),
    )
    .await
    {
        Ok((text, status)) => {
            let _ = crate::session_log::append_agent_turn(
                &ctx.workspace,
                Some(session_id),
                &ctx.endpoint.model,
                prompt,
                &text,
            );
            json_response(
                StatusCode::OK,
                json!({
                    "ok": true,
                    "sessionId": session_id,
                    "status": status,
                    "model": ctx.endpoint.model,
                    "text": text
                }),
            )
        }
        Err(e) => {
            state.errors_total.fetch_add(1, Ordering::Relaxed);
            json_response(StatusCode::INTERNAL_SERVER_ERROR, json!({ "error": e }))
        }
    }
}

fn async_stream_sse(
    initial: Option<TeamRunRecord>,
    target_run: String,
    rx: broadcast::Receiver<String>,
) -> BoxBody {
    let stream = futures_util::stream::unfold(
        (Some(initial), Some(rx)),
        move |(init_opt, rx_opt)| {
            let target = target_run.clone();
            async move {
                if let Some(init) = init_opt {
                    if let Some(rec) = init {
                        let chunk = format!("data: {}\n\n", json!(rec));
                        let done = matches!(
                            rec.status.as_str(),
                            "completed" | "failed" | "cancelled"
                        );
                        let next_rx = if done { None } else { rx_opt };
                        return Some((
                            Ok::<_, std::convert::Infallible>(Frame::data(Bytes::from(chunk))),
                            (None, next_rx),
                        ));
                    }
                    return None;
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
                                    let done = v
                                        .get("status")
                                        .and_then(|s| s.as_str())
                                        .is_some_and(|st| {
                                            matches!(st, "completed" | "failed" | "cancelled")
                                        });
                                    let chunk = format!("data: {msg}\n\n");
                                    let next_rx = if done { None } else { Some(r) };
                                    return Some((
                                        Ok(Frame::data(Bytes::from(chunk))),
                                        (None, next_rx),
                                    ));
                                }
                            }
                        }
                        Err(broadcast::error::RecvError::Lagged(_)) => continue,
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

pub fn run_server_cli(workspace: &Path, flags: &Flags, argv: &[String]) -> i32 {
    let mut port: u16 = std::env::var("CHAMP_SERVER_PORT")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(3148);
    let mut host = "127.0.0.1".to_string();
    let mut allow_remote = std::env::var("CHAMP_ALLOW_UNENCRYPTED_REMOTE")
        .ok()
        .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
    let mut i = 1usize;
    while i < argv.len() {
        match argv[i].as_str() {
            "--port" if i + 1 < argv.len() => {
                if let Ok(p) = argv[i + 1].parse() {
                    port = p;
                }
                i += 2;
            }
            "--host" if i + 1 < argv.len() => {
                host = argv[i + 1].clone();
                i += 2;
            }
            "--allow-remote" => {
                allow_remote = true;
                i += 1;
            }
            _ => i += 1,
        }
    }

    let addr: SocketAddr = match format!("{host}:{port}").parse() {
        Ok(a) => a,
        Err(e) => {
            eprintln!("champ server: invalid bind address {host}:{port}: {e}");
            return 1;
        }
    };
    if !addr.ip().is_loopback() && !allow_remote {
        eprintln!(
            "champ server: refusing cleartext bind on non-loopback {addr} without CHAMP_ALLOW_UNENCRYPTED_REMOTE=1"
        );
        return 1;
    }

    let token = match load_or_create_token() {
        Ok(t) => t,
        Err(e) => {
            eprintln!("champ server: failed to initialize token: {e}");
            return 1;
        }
    };

    let rt = tokio::runtime::Runtime::new().expect("tokio");
    rt.block_on(async move {
        let listener = match TcpListener::bind(addr).await {
            Ok(l) => l,
            Err(e) => {
                eprintln!("champ server: bind failed on {addr}: {e}");
                return 1;
            }
        };
        let state = Arc::new(ServerState::new(workspace, flags, token));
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
                    let io = TokioIo::new(stream);
                    let st = Arc::clone(&state);
                    tokio::spawn(async move {
                        let svc = service_fn(move |req| handle_http_request(Arc::clone(&st), req));
                        let _ = http1::Builder::new().serve_connection(io, svc).await;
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
        eprintln!("usage: champ connect <http://host:port> [--token <tok>] [--session <id>] [prompt]");
        return 2;
    };
    let tok = token
        .or_else(|| std::env::var("CHAMP_SERVER_TOKEN").ok())
        .or_else(|| fs::read_to_string(token_path()).ok().map(|s| s.trim().to_string()))
        .unwrap_or_default();
    if tok.is_empty() {
        eprintln!("error: no bearer token found (--token, CHAMP_SERVER_TOKEN, or ~/.champ/server-token.txt)");
        return 1;
    }

    let rt = tokio::runtime::Runtime::new().expect("tokio");
    let client = Client::builder()
        .timeout(Duration::from_secs(120))
        .build()
        .expect("reqwest");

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

    #[tokio::test]
    async fn http_server_enforces_bearer_auth_and_serves_health_metrics_models() {
        let ws = std::env::temp_dir().join(format!("champ-srv-{}", std::process::id()));
        let _ = fs::remove_dir_all(&ws);
        fs::create_dir_all(&ws).unwrap();

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = Arc::new(ServerState::new(&ws, &Flags::default(), "secret-tok-123".into()));
        let st_bg = Arc::clone(&state);
        let task = tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else { break };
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

        task.abort();
        let _ = fs::remove_dir_all(&ws);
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
                let Ok((stream, _)) = llm_listener.accept().await else { break };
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

        let mut flags = Flags::default();
        flags.base_url = Some(format!("http://{llm_addr}"));
        flags.model = Some("llama3.2".into());
        flags.yes = true;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = Arc::new(ServerState::new(&ws, &flags, "tok-conc-999".into()));
        let st_bg = Arc::clone(&state);
        let task = tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else { break };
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
                    .json(&json!({ "message": format!("hi {i}"), "sessionId": format!("sess-{i}") }))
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
}
