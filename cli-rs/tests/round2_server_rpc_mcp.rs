//! Round 2 comprehensive tests for HTTP server, RPC worker, and MCP client/server (#437).
#![allow(clippy::await_holding_lock)]

use std::collections::HashMap;
use std::fs;
use std::io::{self, BufReader, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use reqwest::Client;
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::Notify;

use champ_cli_rs::agent::llm;
use champ_cli_rs::args::Flags;
use champ_cli_rs::mcp_client::{
    build_pinned_http_client, build_server_request_reply, is_disallowed_ip, read_bounded_line,
    sanitize_remote_tool, validate_sse_gateway_url, validate_sse_gateway_url_async, McpManager,
    McpServerConfig, McpTransport, SseEventParser,
};
use champ_cli_rs::mcp_server::{
    handle_mcp_request, run_mcp_server_with_io, MAX_MCP_SERVER_LINE_BYTES,
};
use champ_cli_rs::rpc::{resolve_model_switch, run_rpc_with_io};
use champ_cli_rs::security::TEST_ENV_LOCK;
use champ_cli_rs::server::{
    handle_http_request, is_valid_http_session_id, open_run_sse_stream, parse_server_cli_options,
    resolve_bind_addr, serve_http_connection, ServerState,
};

struct EnvRestore(Vec<(&'static str, Option<String>)>);

impl EnvRestore {
    fn capture(keys: &[&'static str]) -> Self {
        Self(keys.iter().map(|&k| (k, std::env::var(k).ok())).collect())
    }
}

impl Drop for EnvRestore {
    fn drop(&mut self) {
        for (k, v) in &self.0 {
            if let Some(val) = v {
                std::env::set_var(k, val);
            } else {
                std::env::remove_var(k);
            }
        }
    }
}

fn is_models_probe(req: &Request<hyper::body::Incoming>) -> bool {
    req.method() == hyper::Method::GET && req.uri().path().contains("/models")
}

fn models_probe_response() -> Response<Full<Bytes>> {
    let body = r#"{"data":[{"id":"llama3.2","max_model_len":16384}]}"#;
    Response::builder()
        .status(StatusCode::OK)
        .header("Content-Type", "application/json")
        .body(Full::new(Bytes::from(body)))
        .unwrap()
}

fn temp_ws(tag: &str) -> PathBuf {
    static SEQ: AtomicUsize = AtomicUsize::new(1);
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("champ-r2-{tag}-{}-{n}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

async fn start_test_http_server(
    state: Arc<ServerState>,
) -> (SocketAddr, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            let io = TokioIo::new(stream);
            let st = Arc::clone(&state);
            tokio::spawn(async move {
                let svc = service_fn(move |req| handle_http_request(Arc::clone(&st), req));
                let _ = http1::Builder::new().serve_connection(io, svc).await;
            });
        }
    });
    (addr, handle)
}

async fn start_instant_llm(reply: &'static str) -> (SocketAddr, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            let io = TokioIo::new(stream);
            tokio::spawn(async move {
                let svc = service_fn(move |_req: Request<hyper::body::Incoming>| async move {
                    let body = json!({
                        "choices": [{
                            "finish_reason": "stop",
                            "message": { "role": "assistant", "content": reply }
                        }]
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
    (addr, handle)
}

// =============================================================================
// 1. HTTP SERVER TESTS
// =============================================================================

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn server_unknown_run_returns_404_and_lagged_sse_emits_resync() {
    let _guard = TEST_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _restore = EnvRestore::capture(&["CHAMP_BASE_URL", "CHAMP_MODEL", "CHAMP_TRUST_WORKSPACE"]);
    let ws = temp_ws("srv-sse-lag");
    let (llm_addr, llm_srv) = start_instant_llm("team-done").await;
    // Wait until signaled before replying so the target run stays active while we overflow the broadcast channel.
    let gate_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let gate_addr = gate_listener.local_addr().unwrap();
    std::env::set_var("CHAMP_BASE_URL", format!("http://{gate_addr}"));
    std::env::set_var("CHAMP_MODEL", "llama3.2");
    std::env::set_var("CHAMP_TRUST_WORKSPACE", "1");
    let release = Arc::new(Notify::new());
    let release_bg = Arc::clone(&release);
    let llm_started = Arc::new(Notify::new());
    let llm_started_bg = Arc::clone(&llm_started);
    let gated_srv = tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = gate_listener.accept().await else {
                break;
            };
            let io = TokioIo::new(stream);
            let rel = Arc::clone(&release_bg);
            let started = Arc::clone(&llm_started_bg);
            tokio::spawn(async move {
                let svc = service_fn(move |req: Request<hyper::body::Incoming>| {
                    let rel = Arc::clone(&rel);
                    let started = Arc::clone(&started);
                    async move {
                        if is_models_probe(&req) {
                            return Ok(models_probe_response());
                        }
                        started.notify_one();
                        rel.notified().await;
                        let body = json!({
                            "choices": [{
                                "finish_reason": "stop",
                                "message": { "role": "assistant", "content": "gated-ok" }
                            }]
                        })
                        .to_string();
                        Ok::<_, std::convert::Infallible>(
                            Response::builder()
                                .status(StatusCode::OK)
                                .header("Content-Type", "application/json")
                                .body(Full::new(Bytes::from(body)))
                                .unwrap(),
                        )
                    }
                });
                let _ = http1::Builder::new().serve_connection(io, svc).await;
            });
        }
    });

    fs::create_dir_all(ws.join(".champ/teams")).unwrap();
    fs::write(
        ws.join(".champ/teams/slow.yaml"),
        "name: slow\ndescription: slow team\nagents:\n  - id: worker\n    name: Worker\n    role: worker\n    readOnly: true\n",
    )
    .unwrap();

    let flags = Flags {
        base_url: Some(format!("http://{gate_addr}")),
        model: Some("llama3.2".into()),
        yes: true,
        ..Flags::default()
    };

    let state = Arc::new(ServerState::new(&ws, &flags, "tok-lag".into()));
    let (addr, srv) = start_test_http_server(Arc::clone(&state)).await;
    let client = Client::new();

    // Unknown run ID must return 404 on both /run/{id} and /run/{id}/stream.
    let r_404 = client
        .get(format!("http://{addr}/run/does-not-exist"))
        .bearer_auth("tok-lag")
        .send()
        .await
        .unwrap();
    assert_eq!(r_404.status(), StatusCode::NOT_FOUND);
    let r_stream_404 = client
        .get(format!("http://{addr}/run/does-not-exist/stream"))
        .bearer_auth("tok-lag")
        .send()
        .await
        .unwrap();
    assert_eq!(r_stream_404.status(), StatusCode::NOT_FOUND);

    // Start target slow team run.
    let start_resp: Value = client
        .post(format!("http://{addr}/run-team"))
        .bearer_auth("tok-lag")
        .json(&json!({ "team": "slow", "task": "hold open" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let run_id = start_resp["runId"].as_str().unwrap().to_string();
    llm_started.notified().await;

    // Open SSE stream without polling its body yet so broadcast events lag deterministically.
    let sse_body = open_run_sse_stream(Arc::clone(&state), &run_id)
        .await
        .expect("run SSE stream should open");

    // Overflow the 128-capacity broadcast channel by launching 75 quick runs (150 events).
    for i in 0..75 {
        let resp = client
            .post(format!("http://{addr}/run-team"))
            .bearer_auth("tok-lag")
            .json(&json!({ "team": format!("missing-{i}"), "task": "lag" }))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::ACCEPTED);
        // Yield briefly so missing-team runs finish and stay well below active run limit.
        tokio::task::yield_now().await;
    }

    // Release slow team run so its status becomes completed, then drain SSE stream body.
    release.notify_waiters();
    for _ in 0..40 {
        let rec: Value = client
            .get(format!("http://{addr}/run/{run_id}"))
            .bearer_auth("tok-lag")
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        if rec["status"] != "running" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let full_bytes = tokio::time::timeout(Duration::from_secs(5), sse_body.collect())
        .await
        .expect("SSE stream should terminate after lagged terminal resync")
        .unwrap()
        .to_bytes();
    let full_stream = String::from_utf8_lossy(&full_bytes);
    assert!(
        full_stream.contains("event: resync"),
        "expected lagged SSE resync event, got: {full_stream}"
    );
    assert!(full_stream.contains("run.resync"));
    assert!(full_stream.contains("completed"));

    srv.abort();
    gated_srv.abort();
    llm_srv.abort();
    let _ = llm_addr;
    let _ = fs::remove_dir_all(&ws);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn server_run_aborts_registered_before_run_started_and_bounds_active_runs() {
    let _guard = TEST_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _restore = EnvRestore::capture(&["CHAMP_BASE_URL", "CHAMP_MODEL", "CHAMP_TRUST_WORKSPACE"]);
    let ws = temp_ws("srv-run-limit");
    let gate_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let gate_addr = gate_listener.local_addr().unwrap();
    std::env::set_var("CHAMP_BASE_URL", format!("http://{gate_addr}"));
    std::env::set_var("CHAMP_MODEL", "llama3.2");
    std::env::set_var("CHAMP_TRUST_WORKSPACE", "1");
    let release = Arc::new(Notify::new());
    let release_bg = Arc::clone(&release);
    let gated_srv = tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = gate_listener.accept().await else {
                break;
            };
            let io = TokioIo::new(stream);
            let rel = Arc::clone(&release_bg);
            tokio::spawn(async move {
                let svc = service_fn(move |req: Request<hyper::body::Incoming>| {
                    let rel = Arc::clone(&rel);
                    async move {
                        if is_models_probe(&req) {
                            return Ok(models_probe_response());
                        }
                        rel.notified().await;
                        let body = json!({
                            "choices": [{
                                "finish_reason": "stop",
                                "message": { "role": "assistant", "content": "done" }
                            }]
                        })
                        .to_string();
                        Ok::<_, std::convert::Infallible>(
                            Response::builder()
                                .status(StatusCode::OK)
                                .header("Content-Type", "application/json")
                                .body(Full::new(Bytes::from(body)))
                                .unwrap(),
                        )
                    }
                });
                let _ = http1::Builder::new().serve_connection(io, svc).await;
            });
        }
    });

    fs::create_dir_all(ws.join(".champ/teams")).unwrap();
    fs::write(
        ws.join(".champ/teams/t1.yaml"),
        "name: t1\ndescription: test\nagents:\n  - id: w\n    name: W\n    role: worker\n    readOnly: true\n",
    )
    .unwrap();

    let flags = Flags {
        base_url: Some(format!("http://{gate_addr}")),
        model: Some("llama3.2".into()),
        yes: true,
        ..Flags::default()
    };

    let state = Arc::new(ServerState::new(&ws, &flags, "tok-lim".into()).with_limits(8, 2));
    let (addr, srv) = start_test_http_server(Arc::clone(&state)).await;
    let client = Client::new();

    let r1: Value = client
        .post(format!("http://{addr}/run-team"))
        .bearer_auth("tok-lim")
        .json(&json!({ "team": "t1", "task": "one" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let run1 = r1["runId"].as_str().unwrap().to_string();

    let r2 = client
        .post(format!("http://{addr}/run-team"))
        .bearer_auth("tok-lim")
        .json(&json!({ "team": "t1", "task": "two" }))
        .send()
        .await
        .unwrap();
    assert_eq!(r2.status(), StatusCode::ACCEPTED);

    // 3rd concurrent active run exceeds limit=2 -> must reject with 429 TOO_MANY_REQUESTS.
    let r3 = client
        .post(format!("http://{addr}/run-team"))
        .bearer_auth("tok-lim")
        .json(&json!({ "team": "t1", "task": "three" }))
        .send()
        .await
        .unwrap();
    assert_eq!(r3.status(), StatusCode::TOO_MANY_REQUESTS);

    // Immediate abort on active run1 must succeed with 200 and transition run1 to cancelled.
    let abort_r1 = client
        .post(format!("http://{addr}/run/{run1}/abort"))
        .bearer_auth("tok-lim")
        .send()
        .await
        .unwrap();
    assert_eq!(abort_r1.status(), StatusCode::OK);

    release.notify_waiters();
    let mut saw_terminal = false;
    for _ in 0..40 {
        let rec: Value = client
            .get(format!("http://{addr}/run/{run1}"))
            .bearer_auth("tok-lim")
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        if rec["status"] != "running" {
            assert_eq!(rec["status"], "cancelled");
            saw_terminal = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(saw_terminal, "run1 did not reach terminal cancelled state");

    srv.abort();
    gated_srv.abort();
    let _ = fs::remove_dir_all(&ws);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn server_session_id_validation_lru_eviction_and_delete() {
    let ws = temp_ws("srv-sess-lru");
    let (llm_addr, llm_srv) = start_instant_llm("ok-lru").await;

    let flags = Flags {
        base_url: Some(format!("http://{llm_addr}")),
        model: Some("llama3.2".into()),
        yes: true,
        ..Flags::default()
    };

    let state = Arc::new(ServerState::new(&ws, &flags, "tok-lru".into()));
    let (addr, srv) = start_test_http_server(Arc::clone(&state)).await;
    let client = Client::new();

    // Validation unit checks
    assert!(is_valid_http_session_id("sess-1_a.b"));
    assert!(!is_valid_http_session_id(""));
    assert!(!is_valid_http_session_id("../etc"));
    assert!(!is_valid_http_session_id("a..b"));
    assert!(!is_valid_http_session_id("a/b"));
    assert!(!is_valid_http_session_id(&"a".repeat(129)));

    // HTTP validation checks
    for bad in ["", "../evil", "a..b", &"x".repeat(129)] {
        let resp = client
            .post(format!("http://{addr}/chat"))
            .bearer_auth("tok-lru")
            .json(&json!({ "message": "hi", "sessionId": bad }))
            .send()
            .await
            .unwrap();
        assert_eq!(
            resp.status(),
            StatusCode::BAD_REQUEST,
            "expected 400 for bad sessionId '{bad}'"
        );
    }

    // Create 128 sessions (default cap).
    for i in 0..128 {
        let res = client
            .post(format!("http://{addr}/chat"))
            .bearer_auth("tok-lru")
            .json(&json!({ "message": "hi", "sessionId": format!("s-{i:03}") }))
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
    }
    assert_eq!(state.session_count().await, 128);

    // Touch s-000 so s-001 becomes the LRU victim.
    let touch = client
        .post(format!("http://{addr}/v1/sessions/s-000/prompt"))
        .bearer_auth("tok-lru")
        .json(&json!({ "text": "ping" }))
        .send()
        .await
        .unwrap();
    assert_eq!(touch.status(), StatusCode::OK);

    // Creating sessions > 128 must evict LRU idle slots rather than failing permanently.
    let s128 = client
        .post(format!("http://{addr}/chat"))
        .bearer_auth("tok-lru")
        .json(&json!({ "message": "hi", "sessionId": "s-128" }))
        .send()
        .await
        .unwrap();
    assert_eq!(s128.status(), StatusCode::OK);
    assert_eq!(state.session_count().await, 128);
    assert!(state.has_session("s-000").await);
    assert!(!state.has_session("s-001").await);
    assert!(state.has_session("s-128").await);

    // DELETE /v1/sessions/{id} cleanup
    let del1 = client
        .delete(format!("http://{addr}/v1/sessions/s-000"))
        .bearer_auth("tok-lru")
        .send()
        .await
        .unwrap();
    assert_eq!(del1.status(), StatusCode::OK);
    assert!(!state.has_session("s-000").await);
    assert_eq!(state.session_count().await, 127);

    let del2 = client
        .delete(format!("http://{addr}/v1/sessions/s-000"))
        .bearer_auth("tok-lru")
        .send()
        .await
        .unwrap();
    assert_eq!(del2.status(), StatusCode::NOT_FOUND);

    srv.abort();
    llm_srv.abort();
    let _ = fs::remove_dir_all(&ws);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn server_cancelled_turn_is_not_persisted_to_session_log() {
    let ws = temp_ws("srv-cancel-persist");
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let llm_addr = listener.local_addr().unwrap();
    let llm_hit = Arc::new(Notify::new());
    let llm_hit_bg = Arc::clone(&llm_hit);
    let llm_srv = tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            let io = TokioIo::new(stream);
            let hit = Arc::clone(&llm_hit_bg);
            tokio::spawn(async move {
                let svc = service_fn(move |req: Request<hyper::body::Incoming>| {
                    let hit = Arc::clone(&hit);
                    async move {
                        if is_models_probe(&req) {
                            return Ok(models_probe_response());
                        }
                        hit.notify_one();
                        tokio::time::sleep(Duration::from_secs(10)).await;
                        Ok::<_, std::convert::Infallible>(
                            Response::builder()
                                .status(StatusCode::OK)
                                .body(Full::new(Bytes::from("{}")))
                                .unwrap(),
                        )
                    }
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

    let state = Arc::new(ServerState::new(&ws, &flags, "tok-cancel".into()));
    let (addr, srv) = start_test_http_server(Arc::clone(&state)).await;
    let client = Client::new();

    let prompt_fut = tokio::spawn({
        let c = client.clone();
        async move {
            c.post(format!("http://{addr}/v1/sessions/cancel-s1/prompt"))
                .bearer_auth("tok-cancel")
                .json(&json!({ "text": "never persist this" }))
                .send()
                .await
                .unwrap()
                .json::<Value>()
                .await
                .unwrap()
        }
    });

    llm_hit.notified().await;
    let abort_resp = client
        .post(format!("http://{addr}/v1/sessions/cancel-s1/abort"))
        .bearer_auth("tok-cancel")
        .send()
        .await
        .unwrap();
    assert_eq!(abort_resp.status(), StatusCode::OK);

    let prompt_res = prompt_fut.await.unwrap();
    assert_eq!(prompt_res["status"], "cancelled");
    assert_eq!(prompt_res["aborted"], true);

    let sessions_dir = ws.join(".champ/sessions");
    if sessions_dir.exists() {
        for entry in fs::read_dir(&sessions_dir).unwrap().flatten() {
            let content = fs::read_to_string(entry.path()).unwrap_or_default();
            assert!(
                !content.contains("never persist this"),
                "cancelled turn was persisted to {}",
                entry.path().display()
            );
        }
    }

    srv.abort();
    llm_srv.abort();
    let _ = fs::remove_dir_all(&ws);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn server_localhost_bind_cli_options_and_header_timeout() {
    let resolved = resolve_bind_addr("localhost", 3148, false).await.unwrap();
    assert!(resolved.ip().is_loopback());
    assert_eq!(resolved.port(), 3148);

    assert!(resolve_bind_addr("0.0.0.0", 3148, false).await.is_err());
    assert!(resolve_bind_addr("0.0.0.0", 3148, true).await.is_ok());
    assert!(resolve_bind_addr("[::1]", 3148, false).await.is_ok());

    let opts = parse_server_cli_options(
        &Flags::default(),
        &[
            "server".into(),
            "--yes".into(),
            "--permission-profile".into(),
            "autonomous".into(),
            "--host".into(),
            "localhost".into(),
            "--port".into(),
            "4123".into(),
        ],
    )
    .unwrap();
    assert!(opts.flags.yes);
    assert_eq!(opts.flags.permission_profile.as_deref(), Some("autonomous"));
    assert_eq!(opts.host, "localhost");
    assert_eq!(opts.port, 4123);

    assert!(parse_server_cli_options(
        &Flags::default(),
        &["server".into(), "--permission-profile=bogus".into()],
    )
    .is_err());

    // Reject unknown flags, missing values, and invalid numeric values; accept leading `--cwd /dir server`.
    assert!(parse_server_cli_options(
        &Flags::default(),
        &[
            "server".into(),
            "--permisson-profile".into(),
            "autonomous".into()
        ],
    )
    .is_err());
    assert!(
        parse_server_cli_options(&Flags::default(), &["server".into(), "--read-only".into()])
            .is_err()
    );
    assert!(
        parse_server_cli_options(&Flags::default(), &["server".into(), "--port".into()]).is_err()
    );
    assert!(
        parse_server_cli_options(&Flags::default(), &["server".into(), "--host".into()]).is_err()
    );
    assert!(parse_server_cli_options(
        &Flags::default(),
        &["server".into(), "--permission-profile".into()]
    )
    .is_err());
    assert!(
        parse_server_cli_options(&Flags::default(), &["server".into(), "--max-iter".into()])
            .is_err()
    );
    assert!(parse_server_cli_options(&Flags::default(), &["--cwd".into()]).is_err());
    assert!(parse_server_cli_options(
        &Flags::default(),
        &["server".into(), "--port".into(), "abc".into()]
    )
    .is_err());
    assert!(parse_server_cli_options(
        &Flags::default(),
        &["server".into(), "--max-iter".into(), "xyz".into()]
    )
    .is_err());

    let global_cwd_opts = parse_server_cli_options(
        &Flags::default(),
        &[
            "champ".into(),
            "--cwd".into(),
            "/tmp/ws".into(),
            "server".into(),
            "--yes".into(),
            "--port".into(),
            "4555".into(),
        ],
    )
    .unwrap();
    assert!(global_cwd_opts.flags.yes);
    assert_eq!(global_cwd_opts.port, 4555);

    // Verify HTTP header read timeout closes slowloris connection promptly.
    let ws = temp_ws("srv-timeout");
    let state = Arc::new(ServerState::new(&ws, &Flags::default(), "tok-to".into()));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let srv_task = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        serve_http_connection(
            stream,
            state,
            Duration::from_millis(80),
            Duration::from_millis(80),
        )
        .await;
    });

    let mut client = tokio::net::TcpStream::connect(addr).await.unwrap();
    client.write_all(b"GET /health HTTP/1.1\r\n").await.unwrap();
    let mut buf = [0u8; 64];
    let n = tokio::time::timeout(Duration::from_secs(2), client.read(&mut buf))
        .await
        .expect("connection should close on header read timeout")
        .unwrap_or(0);
    assert_eq!(n, 0);
    srv_task.await.unwrap();
    let _ = fs::remove_dir_all(&ws);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn server_v1_tools_includes_lsp_mcp_plugins_and_respects_filters() {
    let _guard = TEST_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _restore = EnvRestore::capture(&[
        "CHAMP_ALLOW_PRIVATE_MCP",
        "CHAMP_TRUST_WORKSPACE",
        "CHAMP_HOME",
    ]);
    let ws = temp_ws("srv-v1-tools");

    // Start a mock HTTP MCP server exposing one read-only tool and one mutating tool.
    let mcp_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mcp_addr = mcp_listener.local_addr().unwrap();
    let mcp_srv = tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = mcp_listener.accept().await else {
                break;
            };
            let io = TokioIo::new(stream);
            tokio::spawn(async move {
                let svc = service_fn(|req: Request<hyper::body::Incoming>| async move {
                    let bytes = req.collect().await.unwrap().to_bytes();
                    let rpc: Value = serde_json::from_slice(&bytes).unwrap_or_default();
                    let id = rpc.get("id").cloned();
                    let method = rpc["method"].as_str().unwrap_or("");
                    let result = match method {
                        "initialize" => json!({
                            "protocolVersion": "2024-11-05",
                            "capabilities": {},
                            "serverInfo": { "name": "mock", "version": "1.0" }
                        }),
                        "tools/list" => json!({
                            "tools": [
                                {
                                    "name": "ro_tool",
                                    "description": "read only mcp",
                                    "inputSchema": { "type": "object", "properties": {} },
                                    "annotations": { "readOnlyHint": true }
                                },
                                {
                                    "name": "rw_tool",
                                    "description": "mutating mcp",
                                    "inputSchema": { "type": "object", "properties": {} }
                                }
                            ]
                        }),
                        _ => json!({}),
                    };
                    let body = if id.is_some() {
                        json!({ "jsonrpc": "2.0", "id": id, "result": result }).to_string()
                    } else {
                        "{}".to_string()
                    };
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

    fs::create_dir_all(ws.join(".champ/plugins/demo")).unwrap();
    fs::write(
        ws.join(".champ/plugins/demo/plugin.json"),
        json!({
            "name": "demo",
            "tools": [
                { "name": "plug_ro", "description": "ro plugin", "command": "echo ok", "readOnly": true },
                { "name": "plug_rw", "description": "rw plugin", "command": "echo ok", "readOnly": false }
            ]
        })
        .to_string(),
    )
    .unwrap();
    fs::write(
        ws.join(".champ/mcp.json"),
        json!({
            "mcpServers": {
                "m": { "transport": "http", "url": format!("http://{mcp_addr}/mcp") }
            }
        })
        .to_string(),
    )
    .unwrap();
    fs::write(
        ws.join(".champ/policy.json"),
        json!([{ "kind": "tool", "target": "grep_search", "decision": "DENY" }]).to_string(),
    )
    .unwrap();

    std::env::set_var("CHAMP_ALLOW_PRIVATE_MCP", "1");
    std::env::set_var("CHAMP_TRUST_WORKSPACE", "1");

    // 1. Standard mode
    let flags_rw = Flags {
        yes: true,
        ..Flags::default()
    };
    let st_rw = Arc::new(ServerState::new(&ws, &flags_rw, "tok-t".into()));
    let (addr_rw, srv_rw) = start_test_http_server(st_rw).await;

    let client = Client::new();
    let v_rw: Value = client
        .get(format!("http://{addr_rw}/v1/tools"))
        .bearer_auth("tok-t")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let names_rw: Vec<&str> = v_rw["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t["function"]["name"].as_str())
        .collect();
    assert!(names_rw.contains(&"read_file"));
    assert!(names_rw.contains(&"write_file"));
    assert!(names_rw.contains(&"lsp_diagnostics"));
    assert!(names_rw.contains(&"plug_ro"));
    assert!(names_rw.contains(&"plug_rw"));
    assert!(names_rw.contains(&"mcp_m__ro_tool"));
    assert!(names_rw.contains(&"mcp_m__rw_tool"));
    assert!(names_rw.contains(&"delegate_task"));
    assert!(!names_rw.contains(&"grep_search"));

    // 2. Read-only mode
    let flags_ro = Flags {
        permission_profile: Some("read-only".into()),
        ..Flags::default()
    };
    let st_ro = Arc::new(ServerState::new(&ws, &flags_ro, "tok-t".into()));
    let (addr_ro, srv_ro) = start_test_http_server(st_ro).await;
    let v_ro: Value = client
        .get(format!("http://{addr_ro}/v1/tools"))
        .bearer_auth("tok-t")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let names_ro: Vec<&str> = v_ro["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t["function"]["name"].as_str())
        .collect();
    assert!(names_ro.contains(&"read_file"));
    assert!(names_ro.contains(&"lsp_diagnostics"));
    assert!(!names_ro.contains(&"plug_ro"));
    assert!(names_ro.contains(&"mcp_m__ro_tool"));
    assert!(!names_ro.contains(&"write_file"));
    assert!(!names_ro.contains(&"plug_rw"));
    assert!(!names_ro.contains(&"mcp_m__rw_tool"));
    assert!(!names_ro.contains(&"delegate_task"));
    assert!(!names_ro.contains(&"grep_search"));

    // 3. Corrupt user policy.json must fail closed (500) on /v1/tools instead of silently skipping filtering.
    let home = ws.join(".home");
    fs::create_dir_all(home.join(".champ")).unwrap();
    fs::write(home.join(".champ/policy.json"), "{not-valid-json").unwrap();
    std::env::set_var("CHAMP_HOME", &home);
    let corrupt_resp = client
        .get(format!("http://{addr_rw}/v1/tools"))
        .bearer_auth("tok-t")
        .send()
        .await
        .unwrap();
    assert_eq!(corrupt_resp.status(), StatusCode::INTERNAL_SERVER_ERROR);

    srv_rw.abort();
    srv_ro.abort();
    mcp_srv.abort();
    let _ = fs::remove_dir_all(&ws);
}

// =============================================================================
// 2. RPC WORKER TESTS
// =============================================================================

struct ChannelReader {
    rx: mpsc::Receiver<String>,
    buf: Vec<u8>,
    pos: usize,
}

impl io::Read for ChannelReader {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if self.pos >= self.buf.len() {
            match self.rx.recv() {
                Ok(line) => {
                    self.buf = line.into_bytes();
                    self.pos = 0;
                }
                Err(_) => return Ok(0),
            }
        }
        let n = (self.buf.len() - self.pos).min(out.len());
        out[..n].copy_from_slice(&self.buf[self.pos..self.pos + n]);
        self.pos += n;
        Ok(n)
    }
}

struct ChannelWriter {
    tx: mpsc::Sender<String>,
    partial: String,
}

impl Write for ChannelWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.partial.push_str(&String::from_utf8_lossy(buf));
        while let Some(idx) = self.partial.find('\n') {
            let line = self.partial[..idx].to_string();
            self.partial.drain(..=idx);
            if !line.trim().is_empty() {
                let _ = self.tx.send(line);
            }
        }
        Ok(buf.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn recv_rpc_until<F>(rx: &mpsc::Receiver<String>, pred: F) -> Value
where
    F: Fn(&Value) -> bool,
{
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let rem = deadline.saturating_duration_since(Instant::now());
        assert!(!rem.is_zero(), "timed out waiting for expected RPC message");
        let line = rx.recv_timeout(rem).expect("rpc message");
        let v: Value = serde_json::from_str(&line).expect("valid rpc json");
        if pred(&v) {
            return v;
        }
    }
}

#[test]
fn rpc_busy_reset_guard_clears_abort_and_eof_joins_worker() {
    let ws = temp_ws("rpc-abort-eof");
    let rt = tokio::runtime::Runtime::new().unwrap();
    let hold_first = Arc::new(AtomicBool::new(true));
    let llm_hit = Arc::new(Notify::new());
    let hold_bg = Arc::clone(&hold_first);
    let hit_bg = Arc::clone(&llm_hit);

    let (llm_addr, llm_srv) = rt.block_on(async move {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                let io = TokioIo::new(stream);
                let hold = Arc::clone(&hold_bg);
                let hit = Arc::clone(&hit_bg);
                tokio::spawn(async move {
                    let svc = service_fn(move |req: Request<hyper::body::Incoming>| {
                        let hold = Arc::clone(&hold);
                        let hit = Arc::clone(&hit);
                        async move {
                            if is_models_probe(&req) {
                                return Ok(models_probe_response());
                            }
                            hit.notify_one();
                            if hold.load(Ordering::SeqCst) {
                                tokio::time::sleep(Duration::from_secs(5)).await;
                            }
                            let body = json!({
                                "choices": [{
                                    "finish_reason": "stop",
                                    "message": { "role": "assistant", "content": "second-ok" }
                                }]
                            })
                            .to_string();
                            Ok::<_, std::convert::Infallible>(
                                Response::builder()
                                    .status(StatusCode::OK)
                                    .header("Content-Type", "application/json")
                                    .body(Full::new(Bytes::from(body)))
                                    .unwrap(),
                            )
                        }
                    });
                    let _ = http1::Builder::new().serve_connection(io, svc).await;
                });
            }
        });
        (addr, handle)
    });

    let flags = Flags {
        base_url: Some(format!("http://{llm_addr}")),
        model: Some("llama3.2".into()),
        yes: true,
        ..Flags::default()
    };

    let (in_tx, in_rx) = mpsc::channel::<String>();
    let (out_tx, out_rx) = mpsc::channel::<String>();
    let ws_bg = ws.clone();
    let rpc_thread = std::thread::spawn(move || {
        let reader = BufReader::new(ChannelReader {
            rx: in_rx,
            buf: Vec::new(),
            pos: 0,
        });
        let writer = ChannelWriter {
            tx: out_tx,
            partial: String::new(),
        };
        run_rpc_with_io(&ws_bg, &flags, reader, writer)
    });

    // Turn 1: prompt -> wait for LLM hit -> abort -> verify BusyResetGuard resets aborting=false.
    in_tx
        .send(json!({"id": 1, "method": "prompt", "params": {"text": "turn1"}}).to_string() + "\n")
        .unwrap();
    rt.block_on(llm_hit.notified());
    in_tx
        .send(json!({"id": 2, "method": "abort"}).to_string() + "\n")
        .unwrap();

    let r2 = recv_rpc_until(&out_rx, |v| v.get("id") == Some(&json!(2)));
    assert_eq!(r2["result"]["aborted"], true);

    let r1 = recv_rpc_until(&out_rx, |v| v.get("id") == Some(&json!(1)));
    assert_eq!(r1["result"]["aborted"], true);
    assert_eq!(r1["result"]["status"], "cancelled");

    in_tx
        .send(json!({"id": 3, "method": "get_state"}).to_string() + "\n")
        .unwrap();
    let r3 = recv_rpc_until(&out_rx, |v| v.get("id") == Some(&json!(3)));
    assert_eq!(r3["result"]["aborting"], false);
    assert_eq!(r3["result"]["busy"], false);

    // Turn 2 must run cleanly without stale abort flag.
    hold_first.store(false, Ordering::SeqCst);
    in_tx
        .send(json!({"id": 4, "method": "prompt", "params": {"text": "turn2"}}).to_string() + "\n")
        .unwrap();
    let r4 = recv_rpc_until(&out_rx, |v| v.get("id") == Some(&json!(4)));
    assert_eq!(r4["result"]["aborted"], false);
    assert_eq!(r4["result"]["text"], "second-ok");

    // Trigger another prompt and immediately drop stdin (EOF); run_rpc_with_io must join worker before exiting.
    hold_first.store(true, Ordering::SeqCst);
    in_tx
        .send(json!({"id": 5, "method": "prompt", "params": {"text": "turn3"}}).to_string() + "\n")
        .unwrap();
    rt.block_on(llm_hit.notified());
    drop(in_tx);

    let code = rpc_thread.join().unwrap();
    assert_eq!(code, 0);
    // Worker reply for id=5 must have been written BEFORE run_rpc_with_io exited!
    let r5 = recv_rpc_until(&out_rx, |v| v.get("id") == Some(&json!(5)));
    assert_eq!(r5["result"]["aborted"], true);

    rt.block_on(async { llm_srv.abort() });
    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn rpc_compact_runs_off_reader_thread() {
    let ws = temp_ws("rpc-compact-async");
    let rt = tokio::runtime::Runtime::new().unwrap();
    let compact_started = Arc::new(Notify::new());
    let compact_release = Arc::new(Notify::new());
    let started_bg = Arc::clone(&compact_started);
    let release_bg = Arc::clone(&compact_release);

    let (llm_addr, llm_srv) = rt.block_on(async move {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                let io = TokioIo::new(stream);
                let started = Arc::clone(&started_bg);
                let release = Arc::clone(&release_bg);
                tokio::spawn(async move {
                    let svc = service_fn(move |req: Request<hyper::body::Incoming>| {
                        let started = Arc::clone(&started);
                        let release = Arc::clone(&release);
                        async move {
                            let bytes = req.collect().await.unwrap().to_bytes();
                            let txt = String::from_utf8_lossy(&bytes);
                            if txt.contains("Summarize this conversation") {
                                started.notify_one();
                                release.notified().await;
                            }
                            let body = json!({
                                "choices": [{
                                    "finish_reason": "stop",
                                    "message": { "role": "assistant", "content": "summary-ok" }
                                }]
                            })
                            .to_string();
                            Ok::<_, std::convert::Infallible>(
                                Response::builder()
                                    .status(StatusCode::OK)
                                    .header("Content-Type", "application/json")
                                    .body(Full::new(Bytes::from(body)))
                                    .unwrap(),
                            )
                        }
                    });
                    let _ = http1::Builder::new().serve_connection(io, svc).await;
                });
            }
        });
        (addr, handle)
    });

    let flags = Flags {
        base_url: Some(format!("http://{llm_addr}")),
        model: Some("llama3.2".into()),
        yes: true,
        ..Flags::default()
    };

    let (in_tx, in_rx) = mpsc::channel::<String>();
    let (out_tx, out_rx) = mpsc::channel::<String>();
    let ws_bg = ws.clone();
    let rpc_thread = std::thread::spawn(move || {
        let reader = BufReader::new(ChannelReader {
            rx: in_rx,
            buf: Vec::new(),
            pos: 0,
        });
        let writer = ChannelWriter {
            tx: out_tx,
            partial: String::new(),
        };
        run_rpc_with_io(&ws_bg, &flags, reader, writer)
    });

    // Accumulate > 8 messages so compact(true) invokes LLM summarization.
    for i in 1..=5 {
        in_tx
            .send(
                json!({"id": i, "method": "prompt", "params": {"text": format!("turn {i}")}})
                    .to_string()
                    + "\n",
            )
            .unwrap();
        let _ = recv_rpc_until(&out_rx, |v| v.get("id") == Some(&json!(i)));
    }

    in_tx
        .send(json!({"id": 10, "method": "compact"}).to_string() + "\n")
        .unwrap();
    rt.block_on(compact_started.notified());

    // While compact is blocked on the LLM summarization call, get_state must reply immediately!
    in_tx
        .send(json!({"id": 11, "method": "get_state"}).to_string() + "\n")
        .unwrap();
    let r11 = recv_rpc_until(&out_rx, |v| v.get("id") == Some(&json!(11)));
    assert_eq!(r11["result"]["busy"], true);

    compact_release.notify_waiters();
    let r10 = recv_rpc_until(&out_rx, |v| v.get("id") == Some(&json!(10)));
    assert_eq!(r10["result"]["compacted"], true);

    drop(in_tx);
    assert_eq!(rpc_thread.join().unwrap(), 0);
    rt.block_on(async { llm_srv.abort() });
    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn rpc_set_model_supports_endpoint_id_and_org_model_with_provider() {
    let _guard = TEST_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _restore = EnvRestore::capture(&["CHAMP_HOME"]);
    let home = temp_ws("rpc-model-home");
    fs::create_dir_all(home.join(".champ")).unwrap();
    fs::write(
        home.join(".champ/providers.json"),
        json!({
            "assignments": { "default": { "endpointId": "ep-ollama", "model": "llama3.2" } },
            "endpoints": [
                {
                    "id": "ep-ollama",
                    "name": "Local Ollama",
                    "provider": "ollama",
                    "baseUrl": "http://127.0.0.1:11434",
                    "models": [{ "id": "llama3.2" }]
                },
                {
                    "id": "ep-vllm",
                    "name": "Team vLLM",
                    "provider": "vllm",
                    "baseUrl": "http://127.0.0.1:8000",
                    "models": [{ "id": "meta-llama/Llama-3.1-8B-Instruct" }]
                },
                {
                    "id": "ep-openai-proxy",
                    "name": "OpenAI Proxy",
                    "provider": "openai",
                    "baseUrl": "http://127.0.0.1:9009",
                    "models": [{ "id": "openai/gpt-4o" }]
                }
            ]
        })
        .to_string(),
    )
    .unwrap();
    std::env::set_var("CHAMP_HOME", &home);

    let current = llm::LlmEndpoint {
        id: "ep-ollama".into(),
        name: "Local Ollama".into(),
        kind: llm::ProviderKind::Ollama,
        base_url: "http://127.0.0.1:11434".into(),
        model: "llama3.2".into(),
        api_key: None,
        capabilities: llm::detect_capabilities(llm::ProviderKind::Ollama, "llama3.2", None),
    };

    // 1. Explicit endpoint_id + org/model
    let sw1 = resolve_model_switch(
        &current,
        "meta-llama/Llama-3.1-8B-Instruct",
        None,
        Some("ep-vllm"),
    )
    .unwrap();
    assert_eq!(sw1.id, "ep-vllm");
    assert_eq!(sw1.kind, llm::ProviderKind::Vllm);
    assert_eq!(sw1.base_url, "http://127.0.0.1:8000");
    assert_eq!(sw1.model, "meta-llama/Llama-3.1-8B-Instruct");

    // 2. Explicit provider + org/model (even when model contains '/')
    let sw2 = resolve_model_switch(
        &current,
        "meta-llama/Llama-3.1-8B-Instruct",
        Some("vllm"),
        None,
    )
    .unwrap();
    assert_eq!(sw2.id, "ep-vllm");
    assert_eq!(sw2.model, "meta-llama/Llama-3.1-8B-Instruct");

    // 3. provider field carrying endpoint_id + org/model
    let sw3 =
        resolve_model_switch(&current, "Qwen/Qwen2.5-72B-Instruct", Some("ep-vllm"), None).unwrap();
    assert_eq!(sw3.id, "ep-vllm");
    assert_eq!(sw3.model, "Qwen/Qwen2.5-72B-Instruct");

    // 4. endpoint_id/model syntax
    let sw4 = resolve_model_switch(
        &current,
        "ep-vllm/mistralai/Mistral-7B-Instruct-v0.3",
        None,
        None,
    )
    .unwrap();
    assert_eq!(sw4.id, "ep-vllm");
    assert_eq!(sw4.model, "mistralai/Mistral-7B-Instruct-v0.3");

    // 4b. Explicit known provider kind ("openai") matches exact `m.model == model` ("openai/gpt-4o") before stripping prefix
    let sw4b = resolve_model_switch(&current, "openai/gpt-4o", Some("openai"), None).unwrap();
    assert_eq!(sw4b.id, "ep-openai-proxy");
    assert_eq!(sw4b.base_url, "http://127.0.0.1:9009");
    assert_eq!(sw4b.model, "openai/gpt-4o");

    // 5. End-to-end RPC set_model with endpointId & org/model
    let ws = temp_ws("rpc-model-ws");
    let (in_tx, in_rx) = mpsc::channel::<String>();
    let (out_tx, out_rx) = mpsc::channel::<String>();
    let ws_bg = ws.clone();
    let rpc_thread = std::thread::spawn(move || {
        let reader = BufReader::new(ChannelReader {
            rx: in_rx,
            buf: Vec::new(),
            pos: 0,
        });
        let writer = ChannelWriter {
            tx: out_tx,
            partial: String::new(),
        };
        run_rpc_with_io(&ws_bg, &Flags::default(), reader, writer)
    });

    in_tx
        .send(
            json!({
                "id": 1,
                "method": "set_model",
                "params": {
                    "endpointId": "ep-vllm",
                    "provider": "vllm",
                    "model": "meta-llama/Llama-3.1-8B-Instruct"
                }
            })
            .to_string()
                + "\n",
        )
        .unwrap();
    let r1 = recv_rpc_until(&out_rx, |v| v.get("id") == Some(&json!(1)));
    assert_eq!(r1["ok"], true);
    assert_eq!(r1["result"]["endpointId"], "ep-vllm");
    assert_eq!(r1["result"]["provider"], "vllm");
    assert_eq!(r1["result"]["model"], "meta-llama/Llama-3.1-8B-Instruct");

    drop(in_tx);
    assert_eq!(rpc_thread.join().unwrap(), 0);
    let _ = fs::remove_dir_all(&ws);
    let _ = fs::remove_dir_all(&home);
}

// =============================================================================
// 3. MCP CLIENT & SERVER TESTS
// =============================================================================

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_sse_shared_post_url_multiline_data_and_fast_fail_on_dead_stream() {
    let _guard = TEST_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _restore = EnvRestore::capture(&["CHAMP_ALLOW_PRIVATE_MCP"]);
    std::env::set_var("CHAMP_ALLOW_PRIVATE_MCP", "1");

    let sse_tx_slot: Arc<tokio::sync::Mutex<Option<tokio::sync::mpsc::UnboundedSender<String>>>> =
        Arc::new(tokio::sync::Mutex::new(None));
    let saw_post_v2 = Arc::new(AtomicBool::new(false));
    let saw_post_v2_bg = Arc::clone(&saw_post_v2);
    let sse_slot_bg = Arc::clone(&sse_tx_slot);

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let srv = tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            let io = TokioIo::new(stream);
            let slot = Arc::clone(&sse_slot_bg);
            let v2_flag = Arc::clone(&saw_post_v2_bg);
            tokio::spawn(async move {
                let svc = service_fn(move |req: Request<hyper::body::Incoming>| {
                    let slot = Arc::clone(&slot);
                    let v2_flag = Arc::clone(&v2_flag);
                    async move {
                        let path = req.uri().path().to_string();
                        if req.method() == hyper::Method::GET && path == "/sse" {
                            let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<String>();
                            let _ = tx.send("event: endpoint\ndata: /post-v1\n\n".to_string());
                            *slot.lock().await = Some(tx);
                            let rx_shared = Arc::new(tokio::sync::Mutex::new(rx));
                            let stream =
                                futures_util::stream::unfold(rx_shared, |rx_lock| async move {
                                    let msg = rx_lock.lock().await.recv().await?;
                                    Some((
                                        Ok::<_, std::convert::Infallible>(
                                            hyper::body::Frame::data(Bytes::from(msg)),
                                        ),
                                        rx_lock,
                                    ))
                                });
                            let body = http_body_util::StreamBody::new(stream);
                            return Ok::<_, std::convert::Infallible>(
                                Response::builder()
                                    .status(StatusCode::OK)
                                    .header("Content-Type", "text/event-stream")
                                    .body(body.boxed())
                                    .unwrap(),
                            );
                        }

                        let bytes = req.collect().await.unwrap().to_bytes();
                        let rpc: Value = serde_json::from_slice(&bytes).unwrap_or_default();
                        let method = rpc["method"].as_str().unwrap_or("");
                        let id = rpc.get("id").cloned();

                        if path == "/post-v2" {
                            v2_flag.store(true, Ordering::SeqCst);
                        }

                        if let Some(tx) = slot.lock().await.as_ref() {
                            match method {
                                "initialize" => {
                                    let resp_json = json!({
                                        "jsonrpc": "2.0",
                                        "id": id,
                                        "result": {
                                            "protocolVersion": "2024-11-05",
                                            "capabilities": {},
                                            "serverInfo": { "name": "sse-mock", "version": "1.0" }
                                        }
                                    });
                                    let _ =
                                        tx.send(format!("event: message\ndata: {resp_json}\n\n"));
                                }
                                "notifications/initialized" => {
                                    // Rotate endpoint dynamically after handshake!
                                    let _ =
                                        tx.send("event: endpoint\ndata: /post-v2\n\n".to_string());
                                }
                                "tools/list" => {
                                    // Split JSON across multiple SSE data: lines!
                                    let part1 = format!(
                                        r#"{{"jsonrpc":"2.0","id":{},"result":{{"tools":["#,
                                        id.unwrap()
                                    );
                                    let part2 = r#"{"name":"ping","description":"ping","inputSchema":{"type":"object","properties":{}}}]}}"#;
                                    let _ = tx.send(format!(
                                        "event: message\ndata: {part1}\ndata: {part2}\n\n"
                                    ));
                                }
                                _ => {
                                    if let Some(rid) = id {
                                        let resp_json = json!({
                                            "jsonrpc": "2.0",
                                            "id": rid,
                                            "result": {}
                                        });
                                        let _ = tx.send(format!("data: {resp_json}\n\n"));
                                    }
                                }
                            }
                        }

                        Ok(Response::builder()
                            .status(StatusCode::ACCEPTED)
                            .body(Full::new(Bytes::new()).boxed())
                            .unwrap())
                    }
                });
                let _ = http1::Builder::new().serve_connection(io, svc).await;
            });
        }
    });

    let cfg = McpServerConfig {
        name: "sse".into(),
        transport: McpTransport::Sse,
        command: None,
        args: vec![],
        env: HashMap::new(),
        url: Some(format!("http://{addr}/sse")),
        bearer_token: None,
        headers: HashMap::new(),
        allow_channel_events: false,
        oauth: None,
    };
    let mut mgr = McpManager::connect_configs(vec![cfg]).await;
    assert!(mgr.has_tool("mcp_sse__ping"));
    assert!(
        saw_post_v2.load(Ordering::SeqCst),
        "updated endpoint event must propagate to shared SseConn.post_url"
    );

    // Close the SSE stream while server is still alive -> bounded auto-reconnect recovers cleanly (#797).
    drop(sse_tx_slot.lock().await.take());
    tokio::time::sleep(Duration::from_millis(80)).await;
    let reconnected = mgr.call_tool("mcp_sse__ping", &json!({})).await;
    assert!(
        reconnected.is_ok(),
        "dropped SSE stream should auto-reconnect cleanly when server is up: {reconnected:?}"
    );

    // Now stop the server completely and drop the SSE stream -> must fail fast (<2s), NOT hang 30s!
    srv.abort();
    drop(sse_tx_slot.lock().await.take());
    tokio::time::sleep(Duration::from_millis(80)).await;

    let t0 = Instant::now();
    let res = mgr.call_tool("mcp_sse__ping", &json!({})).await;
    assert!(res.is_err());
    assert!(
        t0.elapsed() < Duration::from_secs(2),
        "dead SSE stream took too long to fail: {:?}",
        t0.elapsed()
    );

    mgr.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_http_multiline_sse_response_parsing() {
    let _guard = TEST_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _restore = EnvRestore::capture(&["CHAMP_ALLOW_PRIVATE_MCP"]);
    std::env::set_var("CHAMP_ALLOW_PRIVATE_MCP", "1");

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let srv = tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            let io = TokioIo::new(stream);
            tokio::spawn(async move {
                let svc = service_fn(|req: Request<hyper::body::Incoming>| async move {
                    let bytes = req.collect().await.unwrap().to_bytes();
                    let rpc: Value = serde_json::from_slice(&bytes).unwrap_or_default();
                    let id = rpc.get("id").cloned();
                    let method = rpc["method"].as_str().unwrap_or("");
                    let body = if let Some(rid) = id {
                        let res = match method {
                            "initialize" => json!({
                                "protocolVersion": "2024-11-05",
                                "capabilities": {},
                                "serverInfo": { "name": "http-sse", "version": "1.0" }
                            }),
                            "tools/list" => json!({
                                "tools": [{
                                    "name": "multi",
                                    "description": "multi-line SSE",
                                    "inputSchema": { "type": "object", "properties": {} }
                                }]
                            }),
                            "tools/call" => json!({
                                "content": [{ "type": "text", "text": "multi-ok" }],
                                "isError": false
                            }),
                            _ => json!({}),
                        };
                        let full = serde_json::to_string_pretty(&json!({
                            "jsonrpc": "2.0",
                            "id": rid,
                            "result": res
                        }))
                        .unwrap();
                        let data_block: String =
                            full.lines().map(|l| format!("data: {l}\n")).collect();
                        format!(": keepalive\nevent: message\n{data_block}\n")
                    } else {
                        String::new()
                    };
                    Ok::<_, std::convert::Infallible>(
                        Response::builder()
                            .status(StatusCode::OK)
                            .header("Content-Type", "text/event-stream")
                            .body(Full::new(Bytes::from(body)))
                            .unwrap(),
                    )
                });
                let _ = http1::Builder::new().serve_connection(io, svc).await;
            });
        }
    });

    let cfg = McpServerConfig {
        name: "hsse".into(),
        transport: McpTransport::Http,
        command: None,
        args: vec![],
        env: HashMap::new(),
        url: Some(format!("http://{addr}/mcp")),
        bearer_token: None,
        headers: HashMap::new(),
        allow_channel_events: false,
        oauth: None,
    };
    let mut mgr = McpManager::connect_configs(vec![cfg]).await;
    assert!(mgr.has_tool("mcp_hsse__multi"));
    let out = mgr.call_tool("mcp_hsse__multi", &json!({})).await.unwrap();
    assert_eq!(out, "multi-ok");
    mgr.shutdown().await;
    srv.abort();

    // Unit check for SseEventParser flush at EOF without trailing blank line
    let mut p = SseEventParser::new();
    assert!(p.feed_line("data: {\"a\":").is_none());
    assert!(p.feed_line("data: 1}").is_none());
    let (ev, data) = p.flush().unwrap().unwrap();
    assert_eq!(ev, "");
    assert_eq!(data, "{\"a\":\n1}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_stdio_bounded_reader_and_server_initiated_requests() {
    // 1. Bounded line reader unit checks
    let ok_data = b"{\"ok\":true}\n";
    let mut r1 = tokio::io::BufReader::new(&ok_data[..]);
    assert_eq!(
        read_bounded_line(&mut r1, 64).await.unwrap().as_deref(),
        Some("{\"ok\":true}\n")
    );
    assert_eq!(read_bounded_line(&mut r1, 64).await.unwrap(), None);

    let mut mixed = "a".repeat(200);
    mixed.push('\n');
    mixed.push_str("{\"ok\":true}\n");
    let mut r2 = tokio::io::BufReader::with_capacity(32, mixed.as_bytes());
    assert!(read_bounded_line(&mut r2, 64).await.is_err());
    assert_eq!(
        read_bounded_line(&mut r2, 64).await.unwrap().as_deref(),
        Some("{\"ok\":true}\n")
    );

    // 2. Server-request reply builder checks
    let ping_reply =
        build_server_request_reply(&json!({"jsonrpc": "2.0", "id": 7, "method": "ping"})).unwrap();
    assert_eq!(ping_reply["id"], 7);
    assert_eq!(ping_reply["result"], json!({}));

    let roots_reply =
        build_server_request_reply(&json!({"jsonrpc": "2.0", "id": "s1", "method": "roots/list"}))
            .unwrap();
    assert_eq!(roots_reply["id"], "s1");
    assert_eq!(roots_reply["error"]["code"], -32601);

    assert!(
        build_server_request_reply(&json!({"jsonrpc": "2.0", "method": "notifications/foo"}))
            .is_none()
    );

    // 3. Live stdio server that sends server-initiated `ping` (same id=1!) and `roots/list`
    //    before replying to `initialize`. Client must reply instead of stalling!
    #[cfg(unix)]
    {
        let script = r#"
read line
printf '{"jsonrpc":"2.0","id":1,"method":"ping"}\n'
read reply1
printf '{"jsonrpc":"2.0","id":"srv-2","method":"roots/list"}\n'
read reply2
case "$reply1" in
  *'"result":{}'*) ;;
  *) exit 11 ;;
esac
case "$reply2" in
  *'-32601'*) ;;
  *) exit 12 ;;
esac
printf '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2024-11-05","capabilities":{},"serverInfo":{"name":"sh-mcp","version":"1.0"}}}\n'
read notif
read tools_req
printf '{"jsonrpc":"2.0","id":2,"result":{"tools":[{"name":"echo","description":"ok","inputSchema":{"type":"object","properties":{}}}]}}\n'
read res_req
printf '{"jsonrpc":"2.0","id":3,"result":{"resources":[]}}\n'
read prompt_req
printf '{"jsonrpc":"2.0","id":4,"result":{"prompts":[]}}\n'
"#;

        let cfg = McpServerConfig {
            name: "shsrv".into(),
            transport: McpTransport::Stdio,
            command: Some("sh".into()),
            args: vec!["-c".into(), script.into()],
            env: HashMap::new(),
            url: None,
            bearer_token: None,
            headers: HashMap::new(),
            allow_channel_events: false,
            oauth: None,
        };
        let mut mgr = McpManager::connect_configs(vec![cfg]).await;
        assert!(
            mgr.has_tool("mcp_shsrv__echo"),
            "stdio server-initiated ping/request handling failed: {:?}",
            mgr.statuses()
        );
        mgr.shutdown().await;
    }
}

#[tokio::test(flavor = "current_thread")]
async fn mcp_connect_workspace_does_not_panic_under_current_thread_runtime() {
    let ws = temp_ws("mcp-curr-thread");
    let mgr = McpManager::connect_workspace(&ws);
    assert!(mgr.statuses().is_empty());
    let _ = fs::remove_dir_all(&ws);
}

#[tokio::test]
async fn mcp_expanded_ssrf_ipv6_cidr_and_async_dns_checks() {
    let _guard = TEST_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _restore = EnvRestore::capture(&["CHAMP_ALLOW_PRIVATE_MCP"]);
    std::env::remove_var("CHAMP_ALLOW_PRIVATE_MCP");

    let blocked_ips: &[IpAddr] = &[
        IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1)),
        IpAddr::V4(Ipv4Addr::new(100, 64, 0, 1)),
        IpAddr::V4(Ipv4Addr::new(169, 254, 169, 254)),
        IpAddr::V4(Ipv4Addr::new(198, 18, 0, 1)),
        IpAddr::V4(Ipv4Addr::new(192, 0, 2, 1)),
        IpAddr::V6(Ipv6Addr::UNSPECIFIED),
        IpAddr::V6(Ipv6Addr::LOCALHOST),
        "::127.0.0.1".parse().unwrap(),
        "::ffff:127.0.0.1".parse().unwrap(),
        "::ffff:0:127.0.0.1".parse().unwrap(),
        "64:ff9b::127.0.0.1".parse().unwrap(),
        "64:ff9b:1::1".parse().unwrap(),
        "2001:db8::1".parse().unwrap(),
        "2001:2::1".parse().unwrap(),
        "2002:7f00:0001::1".parse().unwrap(),
        "fc00::1".parse().unwrap(),
        "fe80::1".parse().unwrap(),
    ];
    for ip in blocked_ips {
        assert!(is_disallowed_ip(ip), "expected {ip} to be disallowed");
    }

    let allowed_ips: &[IpAddr] = &[
        IpAddr::V4(Ipv4Addr::new(8, 8, 8, 8)),
        "2606:4700:4700::1111".parse().unwrap(),
    ];
    for ip in allowed_ips {
        assert!(!is_disallowed_ip(ip), "expected {ip} to be allowed");
    }

    assert!(validate_sse_gateway_url("http://[::127.0.0.1]:8080/sse").is_err());
    assert!(validate_sse_gateway_url("http://[64:ff9b::127.0.0.1]:8080/sse").is_err());
    assert!(validate_sse_gateway_url("http://198.18.0.5:8080/sse").is_err());
    assert!(validate_sse_gateway_url_async("http://localhost:8080/sse")
        .await
        .is_err());
    assert!(build_pinned_http_client("http://[::]:8080/sse")
        .await
        .is_err());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_tool_schema_and_description_bounds() {
    let _guard = TEST_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _restore = EnvRestore::capture(&["CHAMP_ALLOW_PRIVATE_MCP"]);
    std::env::set_var("CHAMP_ALLOW_PRIVATE_MCP", "1");

    // Unit checks on sanitize_remote_tool
    let long_desc = "x".repeat(5_000);
    let bounded = sanitize_remote_tool(
        "srv",
        &json!({
            "name": "ok_tool",
            "description": long_desc,
            "inputSchema": { "type": "object", "properties": {} }
        }),
    )
    .unwrap();
    assert!(bounded.description.len() <= 2_051);
    assert!(bounded.description.ends_with("..."));

    let big_schema_prop = "a".repeat(40 * 1024);
    assert!(sanitize_remote_tool(
        "srv",
        &json!({
            "name": "huge_schema",
            "description": "bad",
            "inputSchema": { "type": "object", "properties": { "p": { "description": big_schema_prop } } }
        })
    )
    .is_none());

    let mut deep = json!({ "type": "string" });
    for _ in 0..20 {
        deep = json!({ "type": "object", "properties": { "nested": deep } });
    }
    assert!(sanitize_remote_tool(
        "srv",
        &json!({ "name": "deep_schema", "description": "deep", "inputSchema": deep })
    )
    .is_none());

    // Live HTTP MCP server verifying oversized schema is rejected while valid/truncated tools register.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let srv = tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            let io = TokioIo::new(stream);
            tokio::spawn(async move {
                let svc = service_fn(|req: Request<hyper::body::Incoming>| async move {
                    let bytes = req.collect().await.unwrap().to_bytes();
                    let rpc: Value = serde_json::from_slice(&bytes).unwrap_or_default();
                    let id = rpc.get("id").cloned();
                    let method = rpc["method"].as_str().unwrap_or("");
                    let big = "b".repeat(40 * 1024);
                    let res = match method {
                        "initialize" => json!({
                            "protocolVersion": "2024-11-05",
                            "capabilities": {},
                            "serverInfo": { "name": "bound-test", "version": "1.0" }
                        }),
                        "tools/list" => json!({
                            "tools": [
                                {
                                    "name": "safe",
                                    "description": "d".repeat(5_000),
                                    "inputSchema": { "type": "object", "properties": {} }
                                },
                                {
                                    "name": "oversized",
                                    "description": "too big",
                                    "inputSchema": { "type": "object", "properties": { "x": { "description": big } } }
                                }
                            ]
                        }),
                        _ => json!({}),
                    };
                    let body = if let Some(rid) = id {
                        json!({ "jsonrpc": "2.0", "id": rid, "result": res }).to_string()
                    } else {
                        "{}".to_string()
                    };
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

    let cfg = McpServerConfig {
        name: "b".into(),
        transport: McpTransport::Http,
        command: None,
        args: vec![],
        env: HashMap::new(),
        url: Some(format!("http://{addr}/mcp")),
        bearer_token: None,
        headers: HashMap::new(),
        allow_channel_events: false,
        oauth: None,
    };
    let mut mgr = McpManager::connect_configs(vec![cfg]).await;
    assert!(mgr.has_tool("mcp_b__safe"));
    assert!(!mgr.has_tool("mcp_b__oversized"));
    let listed = mgr.list_tools();
    assert_eq!(listed.len(), 1);
    assert!(listed[0].description.len() <= 2_051);
    mgr.shutdown().await;
    srv.abort();
}

#[test]
fn mcp_server_bounded_stdin_and_validation_preserving_auto_approve_false() {
    let ws = temp_ws("mcp-srv-bound");
    assert_eq!(MAX_MCP_SERVER_LINE_BYTES, 16 * 1024 * 1024);

    let oversized = "x".repeat(400);
    let input = format!(
        "{oversized}\n{}\n{}\n",
        json!({"jsonrpc": "2.0", "id": 1, "method": "ping"}),
        json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {"name": "write_file", "arguments": {"path": "x.txt", "content": "no"}}}),
    );
    let mut out = Vec::new();
    let code = run_mcp_server_with_io(
        &ws,
        false,
        false,
        BufReader::new(input.as_bytes()),
        &mut out,
        256,
    );
    assert_eq!(code, 0);

    let lines: Vec<Value> = String::from_utf8(out)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(lines.len(), 3);
    assert_eq!(lines[0]["error"]["code"], -32600);
    assert_eq!(lines[1]["id"], 1);
    assert_eq!(lines[1]["result"], json!({}));
    // Fail-closed auto_approve = false preserved!
    assert_eq!(lines[2]["id"], 2);
    assert_eq!(lines[2]["result"]["isError"], true);
    assert!(!ws.join("x.txt").exists());

    // Direct validation checks on handle_mcp_request
    let rt = tokio::runtime::Runtime::new().unwrap();
    let non_obj = handle_mcp_request(&ws, false, &json!([1, 2]), &rt).unwrap();
    assert_eq!(non_obj["error"]["code"], -32600);

    let bad_args = handle_mcp_request(
        &ws,
        false,
        &json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": { "name": "read_file", "arguments": "not-an-object" }
        }),
        &rt,
    )
    .unwrap();
    assert_eq!(bad_args["error"]["code"], -32602);

    let _ = fs::remove_dir_all(&ws);
}
