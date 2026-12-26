//! Deterministic local OpenAI-compatible mock server for runtime tests (#650).
//!
//! Binds strictly to `127.0.0.1:0` with no external network access. Supports:
//! - `GET /v1/models`
//! - `POST /v1/chat/completions` (non-streaming JSON and SSE streaming)
//! - scripted text, tool-call, HTTP error, malformed, delayed, and disconnect responses
//! - deterministic request capture with automatic credential/secret redaction

use bytes::Bytes;
use http::{Method, Request, Response, StatusCode};
use http_body_util::{BodyExt, Full};
use hyper::body::Incoming;
use hyper::service::service_fn;
use hyper_util::rt::TokioIo;
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::net::TcpListener;
use tokio::sync::oneshot;

/// One scripted response returned by `MockOpenAiServer` for `/v1/chat/completions`.
#[allow(dead_code)]
#[derive(Debug, Clone)]
pub enum ScriptedResponse {
    /// Non-streaming JSON chat completion with plain assistant text.
    Text {
        content: String,
        model: String,
        finish_reason: String,
    },
    /// SSE streaming chat completion broken into deterministic chunks.
    StreamText {
        chunks: Vec<String>,
        model: String,
        delay_per_chunk: Duration,
    },
    /// Non-streaming tool-call completion.
    ToolCall {
        id: String,
        name: String,
        arguments_json: String,
        model: String,
    },
    /// SSE streaming tool-call completion (name + arguments split into deltas).
    StreamToolCall {
        id: String,
        name: String,
        arguments_chunks: Vec<String>,
        model: String,
    },
    /// HTTP error status with JSON error payload.
    HttpError { status: u16, message: String },
    /// Malformed / unparseable JSON body with HTTP 200.
    MalformedBody { raw: String },
    /// Delay before returning a normal text response (for timeout/cancel tests).
    DelayedText { delay: Duration, content: String },
    /// Truncated SSE stream that ends abruptly without `[DONE]`.
    TruncatedStream { partial_chunk: String },
}

/// Sanitized capture of an incoming request — never stores raw credentials or
/// Authorization header values.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapturedRequest {
    pub method: String,
    pub path: String,
    pub had_auth_header: bool,
    pub stream_requested: bool,
    pub model: Option<String>,
    pub message_count: usize,
    pub has_tool_messages: bool,
    pub last_role: Option<String>,
    /// Scrubbed summary of user/tool content (secrets redacted).
    pub last_content_scrubbed: Option<String>,
}

struct SharedState {
    models: Vec<String>,
    script: VecDeque<ScriptedResponse>,
    captured: Vec<CapturedRequest>,
    store_content_summary: bool,
}

/// Handle to a running local mock OpenAI-compatible server.
pub struct MockOpenAiServer {
    addr: SocketAddr,
    shared: Arc<Mutex<SharedState>>,
    shutdown_tx: Option<oneshot::Sender<()>>,
}

impl MockOpenAiServer {
    pub async fn start(models: Vec<String>, script: Vec<ScriptedResponse>) -> Self {
        Self::start_with_options(models, script, true).await
    }

    pub async fn start_with_options(
        models: Vec<String>,
        script: Vec<ScriptedResponse>,
        store_content_summary: bool,
    ) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind local mock openai listener");
        let addr = listener.local_addr().expect("mock listener local_addr");
        let shared = Arc::new(Mutex::new(SharedState {
            models,
            script: script.into_iter().collect(),
            captured: Vec::new(),
            store_content_summary,
        }));
        let (shutdown_tx, mut shutdown_rx) = oneshot::channel::<()>();
        let shared_loop = Arc::clone(&shared);

        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = &mut shutdown_rx => break,
                    accept_res = listener.accept() => {
                        let Ok((stream, _)) = accept_res else {
                            break;
                        };
                        let io = TokioIo::new(stream);
                        let shared_conn = Arc::clone(&shared_loop);
                        tokio::spawn(async move {
                            let svc = service_fn(move |req: Request<Incoming>| {
                                let st = Arc::clone(&shared_conn);
                                async move { handle_request(req, st).await }
                            });
                            let _ = hyper::server::conn::http1::Builder::new()
                                .serve_connection(io, svc)
                                .await;
                        });
                    }
                }
            }
        });

        Self {
            addr,
            shared,
            shutdown_tx: Some(shutdown_tx),
        }
    }

    #[allow(dead_code)]
    pub fn base_url(&self) -> String {
        format!("http://{}", self.addr)
    }

    pub fn chat_completions_url(&self) -> String {
        format!("http://{}/v1/chat/completions", self.addr)
    }

    #[allow(dead_code)]
    pub fn models_url(&self) -> String {
        format!("http://{}/v1/models", self.addr)
    }

    #[allow(dead_code)]
    pub fn push_response(&self, resp: ScriptedResponse) {
        self.shared.lock().unwrap().script.push_back(resp);
    }

    #[allow(dead_code)]
    pub fn captured_requests(&self) -> Vec<CapturedRequest> {
        self.shared.lock().unwrap().captured.clone()
    }

    pub fn shutdown(&mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
    }
}

impl Drop for MockOpenAiServer {
    fn drop(&mut self) {
        self.shutdown();
    }
}

async fn handle_request(
    req: Request<Incoming>,
    shared: Arc<Mutex<SharedState>>,
) -> Result<Response<Full<Bytes>>, std::convert::Infallible> {
    let method = req.method().clone();
    let path = req.uri().path().to_string();
    let had_auth_header = req.headers().contains_key(http::header::AUTHORIZATION);
    let body_bytes = req
        .into_body()
        .collect()
        .await
        .map(|c| c.to_bytes())
        .unwrap_or_default();

    let (store_summary, models, next_script) = {
        let mut st = shared.lock().unwrap();
        let next = if method == Method::POST && path == "/v1/chat/completions" {
            st.script.pop_front()
        } else {
            None
        };
        (st.store_content_summary, st.models.clone(), next)
    };

    let parsed: Option<Value> = serde_json::from_slice(&body_bytes).ok();
    let captured = build_captured_request(
        method.as_str(),
        &path,
        had_auth_header,
        parsed.as_ref(),
        store_summary,
    );
    shared.lock().unwrap().captured.push(captured);

    if method == Method::GET && path == "/v1/models" {
        let data: Vec<Value> = models
            .into_iter()
            .map(|id| json!({ "id": id, "object": "model" }))
            .collect();
        let body = serde_json::to_vec(&json!({ "object": "list", "data": data })).unwrap();
        return Ok(json_response(StatusCode::OK, body));
    }

    if method == Method::POST && path == "/v1/chat/completions" {
        let Some(script) = next_script else {
            let body = serde_json::to_vec(&json!({
                "error": { "message": "mock script exhausted", "type": "mock_exhausted" }
            }))
            .unwrap();
            return Ok(json_response(StatusCode::INTERNAL_SERVER_ERROR, body));
        };
        return Ok(execute_script(script).await);
    }

    let body = serde_json::to_vec(&json!({
        "error": { "message": format!("unhandled mock route: {method} {path}") }
    }))
    .unwrap();
    Ok(json_response(StatusCode::NOT_FOUND, body))
}

fn build_captured_request(
    method: &str,
    path: &str,
    had_auth_header: bool,
    parsed: Option<&Value>,
    store_content_summary: bool,
) -> CapturedRequest {
    let model = parsed
        .and_then(|v| v.get("model"))
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());
    let stream_requested = parsed
        .and_then(|v| v.get("stream"))
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let msgs = parsed
        .and_then(|v| v.get("messages"))
        .and_then(|v| v.as_array());
    let message_count = msgs.map(|a| a.len()).unwrap_or(0);
    let has_tool_messages = msgs
        .map(|a| {
            a.iter()
                .any(|m| m.get("role").and_then(|r| r.as_str()) == Some("tool"))
        })
        .unwrap_or(false);
    let last_msg = msgs.and_then(|a| a.last());
    let last_role = last_msg
        .and_then(|m| m.get("role"))
        .and_then(|r| r.as_str())
        .map(|s| s.to_string());
    let last_content_scrubbed = if store_content_summary {
        last_msg
            .and_then(|m| m.get("content"))
            .and_then(|c| c.as_str())
            .map(champ_cli_rs::security::scrub_secrets_in_text)
    } else {
        None
    };

    CapturedRequest {
        method: method.to_string(),
        path: path.to_string(),
        had_auth_header,
        stream_requested,
        model,
        message_count,
        has_tool_messages,
        last_role,
        last_content_scrubbed,
    }
}

async fn execute_script(script: ScriptedResponse) -> Response<Full<Bytes>> {
    match script {
        ScriptedResponse::Text {
            content,
            model,
            finish_reason,
        } => {
            let body = serde_json::to_vec(&json!({
                "id": "chatcmpl-mock-text",
                "object": "chat.completion",
                "model": model,
                "choices": [{
                    "index": 0,
                    "message": { "role": "assistant", "content": content },
                    "finish_reason": finish_reason
                }]
            }))
            .unwrap();
            json_response(StatusCode::OK, body)
        }
        ScriptedResponse::StreamText {
            chunks,
            model,
            delay_per_chunk,
        } => {
            let mut out = String::new();
            for chunk in chunks {
                if !delay_per_chunk.is_zero() {
                    tokio::time::sleep(delay_per_chunk).await;
                }
                let evt = json!({
                    "id": "chatcmpl-mock-stream",
                    "object": "chat.completion.chunk",
                    "model": model,
                    "choices": [{
                        "index": 0,
                        "delta": { "content": chunk },
                        "finish_reason": Value::Null
                    }]
                });
                out.push_str(&format!("data: {evt}\n\n"));
            }
            out.push_str("data: [DONE]\n\n");
            sse_response(out)
        }
        ScriptedResponse::ToolCall {
            id,
            name,
            arguments_json,
            model,
        } => {
            let body = serde_json::to_vec(&json!({
                "id": "chatcmpl-mock-tool",
                "object": "chat.completion",
                "model": model,
                "choices": [{
                    "index": 0,
                    "message": {
                        "role": "assistant",
                        "content": Value::Null,
                        "tool_calls": [{
                            "id": id,
                            "type": "function",
                            "function": {
                                "name": name,
                                "arguments": arguments_json
                            }
                        }]
                    },
                    "finish_reason": "tool_calls"
                }]
            }))
            .unwrap();
            json_response(StatusCode::OK, body)
        }
        ScriptedResponse::StreamToolCall {
            id,
            name,
            arguments_chunks,
            model,
        } => {
            let mut out = String::new();
            let first = json!({
                "id": "chatcmpl-mock-stream-tool",
                "object": "chat.completion.chunk",
                "model": model,
                "choices": [{
                    "index": 0,
                    "delta": {
                        "role": "assistant",
                        "tool_calls": [{
                            "index": 0,
                            "id": id,
                            "type": "function",
                            "function": { "name": name, "arguments": "" }
                        }]
                    },
                    "finish_reason": Value::Null
                }]
            });
            out.push_str(&format!("data: {first}\n\n"));
            for arg_part in arguments_chunks {
                let evt = json!({
                    "id": "chatcmpl-mock-stream-tool",
                    "object": "chat.completion.chunk",
                    "model": model,
                    "choices": [{
                        "index": 0,
                        "delta": {
                            "tool_calls": [{
                                "index": 0,
                                "function": { "arguments": arg_part }
                            }]
                        },
                        "finish_reason": Value::Null
                    }]
                });
                out.push_str(&format!("data: {evt}\n\n"));
            }
            let done_evt = json!({
                "id": "chatcmpl-mock-stream-tool",
                "object": "chat.completion.chunk",
                "model": model,
                "choices": [{
                    "index": 0,
                    "delta": {},
                    "finish_reason": "tool_calls"
                }]
            });
            out.push_str(&format!("data: {done_evt}\n\n"));
            out.push_str("data: [DONE]\n\n");
            sse_response(out)
        }
        ScriptedResponse::HttpError { status, message } => {
            let code = StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
            let body = serde_json::to_vec(&json!({
                "error": { "message": message, "type": "mock_error" }
            }))
            .unwrap();
            json_response(code, body)
        }
        ScriptedResponse::MalformedBody { raw } => json_response(StatusCode::OK, raw.into_bytes()),
        ScriptedResponse::DelayedText { delay, content } => {
            tokio::time::sleep(delay).await;
            let body = serde_json::to_vec(&json!({
                "id": "chatcmpl-mock-delayed",
                "object": "chat.completion",
                "model": "mock-model",
                "choices": [{
                    "index": 0,
                    "message": { "role": "assistant", "content": content },
                    "finish_reason": "stop"
                }]
            }))
            .unwrap();
            json_response(StatusCode::OK, body)
        }
        ScriptedResponse::TruncatedStream { partial_chunk } => {
            sse_response(format!("data: {partial_chunk}\n\n"))
        }
    }
}

fn json_response(status: StatusCode, body: Vec<u8>) -> Response<Full<Bytes>> {
    Response::builder()
        .status(status)
        .header(http::header::CONTENT_TYPE, "application/json")
        .body(Full::new(Bytes::from(body)))
        .unwrap()
}

fn sse_response(body: String) -> Response<Full<Bytes>> {
    Response::builder()
        .status(StatusCode::OK)
        .header(http::header::CONTENT_TYPE, "text/event-stream")
        .body(Full::new(Bytes::from(body)))
        .unwrap()
}
