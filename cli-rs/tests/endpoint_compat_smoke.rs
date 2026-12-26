//! Compatibility smoke tests for Champ's existing Ollama and OpenAI-compatible
//! endpoint paths (#659).
//!
//! Covers:
//! - request/response and SSE streaming paths
//! - model selection
//! - tool-call parsing
//! - explicit error classification (connection, authentication, model_not_found, protocol_incompatible)
//! - cancellation
//! - credential redaction (secrets are never printed)
//!
//! Optional live smoke tests are `#[ignore]` and driven by env vars documented
//! in `docs/ENDPOINT_SMOKE_TESTS.md`.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::thread;

use champ_cli_rs::agent::llm::{chat_stream, detect_capabilities, LlmEndpoint, ProviderKind};
use serde_json::{json, Value};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EndpointErrorKind {
    Connection,
    Authentication,
    ModelNotFound,
    ProtocolIncompatible,
}

fn classify_endpoint_error(err: &str) -> EndpointErrorKind {
    let lower = err.to_ascii_lowercase();
    if lower.contains("401")
        || lower.contains("403")
        || lower.contains("unauthorized")
        || lower.contains("invalid api key")
        || lower.contains("authentication")
    {
        return EndpointErrorKind::Authentication;
    }
    if lower.contains("404") || lower.contains("model not found") || lower.contains("not found") {
        return EndpointErrorKind::ModelNotFound;
    }
    if lower.contains("connection refused")
        || lower.contains("connect error")
        || lower.contains("timed out")
        || lower.contains("dns")
        || lower.contains("failed to send")
        || lower.contains("error sending request")
        || lower.contains("tcp")
    {
        return EndpointErrorKind::Connection;
    }
    EndpointErrorKind::ProtocolIncompatible
}

fn redact_secret(msg: &str, secret: &str) -> String {
    if secret.is_empty() {
        return msg.to_string();
    }
    msg.replace(secret, "[REDACTED]")
}

fn spawn_single_http_server(
    status: u16,
    content_type: &'static str,
    body: String,
) -> (String, thread::JoinHandle<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock server");
    let addr = listener.local_addr().unwrap();
    let handle = thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept");
        let mut buf = [0u8; 16_384];
        let n = stream.read(&mut buf).unwrap_or(0);
        let req = String::from_utf8_lossy(&buf[..n]).to_string();
        let reason = match status {
            200 => "OK",
            401 => "Unauthorized",
            404 => "Not Found",
            _ => "Error",
        };
        let resp = format!(
            "HTTP/1.1 {status} {reason}\r\nContent-Type: {content_type}\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        let _ = stream.write_all(resp.as_bytes());
        req
    });
    (format!("http://{addr}"), handle)
}

#[tokio::test]
async fn openai_compat_streaming_and_tool_call_parsing_smoke() {
    let sse_body = format!(
        "data: {}\n\ndata: [DONE]\n\n",
        json!({
            "choices": [{
                "delta": {
                    "content": "Checking file.",
                    "tool_calls": [{
                        "index": 0,
                        "id": "call_smoke_1",
                        "type": "function",
                        "function": { "name": "read_file", "arguments": "{\"path\":\"README.md\"}" }
                    }]
                },
                "finish_reason": "tool_calls"
            }],
            "usage": { "prompt_tokens": 10, "completion_tokens": 5, "total_tokens": 15 }
        })
    );
    let (base_url, srv) = spawn_single_http_server(200, "text/event-stream", sse_body);
    let secret = "sk-smoke-secret-value-never-log";
    let ep = LlmEndpoint {
        id: "smoke-openai".into(),
        name: "Smoke OpenAI".into(),
        kind: ProviderKind::OpenAiCompatible,
        base_url,
        model: "smoke-model-v1".into(),
        api_key: Some(secret.into()),
        capabilities: detect_capabilities(ProviderKind::OpenAiCompatible, "smoke-model-v1", None),
    };
    let messages = vec![json!({ "role": "user", "content": "Say hi" })];
    let mut streamed = String::new();
    let mut on_delta = |delta: &str| streamed.push_str(delta);
    let resp = chat_stream(&ep, &messages, &[], Some(&mut on_delta), None)
        .await
        .expect("openai compat smoke succeeds");
    let raw_req = srv.join().unwrap();

    assert!(raw_req.contains("smoke-model-v1"), "model selection sent");
    assert_eq!(streamed, "Checking file.");
    assert_eq!(resp.tool_calls.len(), 1);
    assert_eq!(resp.tool_calls[0].name, "read_file");
}

#[tokio::test]
async fn ollama_chat_path_and_tool_call_parsing_smoke() {
    let sse_body = format!(
        "data: {}\n\ndata: [DONE]\n\n",
        json!({
            "choices": [{
                "delta": {
                    "content": "Running lookup.",
                    "tool_calls": [{
                        "index": 0,
                        "id": "call_ollama_1",
                        "type": "function",
                        "function": { "name": "list_files", "arguments": "{\"path\":\".\"}" }
                    }]
                },
                "finish_reason": "tool_calls"
            }],
            "usage": { "prompt_tokens": 9, "completion_tokens": 4, "total_tokens": 13 }
        })
    );
    let (base_url, srv) = spawn_single_http_server(200, "text/event-stream", sse_body);
    let ep = LlmEndpoint {
        id: "smoke-ollama".into(),
        name: "Smoke Ollama".into(),
        kind: ProviderKind::Ollama,
        base_url,
        model: "llama3.2:latest".into(),
        api_key: None,
        capabilities: detect_capabilities(ProviderKind::Ollama, "llama3.2:latest", None),
    };
    let messages: Vec<Value> = vec![json!({ "role": "user", "content": "List files" })];
    let mut streamed = String::new();
    let mut on_delta = |delta: &str| streamed.push_str(delta);
    let resp = chat_stream(&ep, &messages, &[], Some(&mut on_delta), None)
        .await
        .expect("ollama smoke succeeds");
    let raw_req = srv.join().unwrap();

    assert!(raw_req.contains("llama3.2:latest"), "ollama model selection sent");
    assert_eq!(
        if streamed.is_empty() {
            resp.content.as_str()
        } else {
            streamed.as_str()
        },
        "Running lookup."
    );
    assert_eq!(resp.tool_calls.len(), 1);
    assert_eq!(resp.tool_calls[0].name, "list_files");
}

#[tokio::test]
async fn error_classification_distinguishes_auth_model_connection_and_protocol() {
    // 401 auth error + credential redaction check
    let secret = "sk-must-not-leak-987654";
    let (auth_url, auth_srv) = spawn_single_http_server(
        401,
        "application/json",
        json!({ "error": { "message": "Invalid API key" } }).to_string(),
    );
    let auth_ep = LlmEndpoint {
        id: "auth-err".into(),
        name: "Auth Err".into(),
        kind: ProviderKind::OpenAiCompatible,
        base_url: auth_url,
        model: "m".into(),
        api_key: Some(secret.into()),
        capabilities: detect_capabilities(ProviderKind::OpenAiCompatible, "m", None),
    };
    let auth_err = chat_stream(
        &auth_ep,
        &[json!({ "role": "user", "content": "hi" })],
        &[],
        None,
        None,
    )
    .await
    .unwrap_err();
    let _ = auth_srv.join();
    assert_eq!(classify_endpoint_error(&auth_err), EndpointErrorKind::Authentication);
    assert!(!auth_err.contains(secret), "secret leaked in error: {auth_err}");
    assert!(!redact_secret(&format!("bad {secret}"), secret).contains(secret));

    // 404 model not found
    let (nf_url, nf_srv) = spawn_single_http_server(
        404,
        "application/json",
        json!({ "error": "model not found" }).to_string(),
    );
    let nf_ep = LlmEndpoint {
        id: "nf-err".into(),
        name: "NF Err".into(),
        kind: ProviderKind::Ollama,
        base_url: nf_url,
        model: "missing-model".into(),
        api_key: None,
        capabilities: detect_capabilities(ProviderKind::Ollama, "missing-model", None),
    };
    let nf_err = chat_stream(
        &nf_ep,
        &[json!({ "role": "user", "content": "hi" })],
        &[],
        None,
        None,
    )
    .await
    .unwrap_err();
    let _ = nf_srv.join();
    assert_eq!(classify_endpoint_error(&nf_err), EndpointErrorKind::ModelNotFound);

    // Connection refused (port 9)
    let conn_ep = LlmEndpoint {
        id: "conn-err".into(),
        name: "Conn Err".into(),
        kind: ProviderKind::Ollama,
        base_url: "http://127.0.0.1:9".into(),
        model: "llama3.2".into(),
        api_key: None,
        capabilities: detect_capabilities(ProviderKind::Ollama, "llama3.2", None),
    };
    let conn_err = chat_stream(
        &conn_ep,
        &[json!({ "role": "user", "content": "hi" })],
        &[],
        None,
        None,
    )
    .await
    .unwrap_err();
    assert_eq!(classify_endpoint_error(&conn_err), EndpointErrorKind::Connection);

    // Protocol classification check
    assert_eq!(
        classify_endpoint_error("unexpected response payload: missing choices"),
        EndpointErrorKind::ProtocolIncompatible
    );
}

#[tokio::test]
async fn cancellation_flag_stops_endpoint_request() {
    let cancel = Arc::new(AtomicBool::new(true));
    let ep = LlmEndpoint {
        id: "cancel".into(),
        name: "Cancel".into(),
        kind: ProviderKind::OpenAiCompatible,
        base_url: "http://127.0.0.1:9".into(),
        model: "m".into(),
        api_key: None,
        capabilities: detect_capabilities(ProviderKind::OpenAiCompatible, "m", None),
    };
    let res = chat_stream(
        &ep,
        &[json!({ "role": "user", "content": "hi" })],
        &[],
        None,
        Some(&cancel),
    )
    .await;
    assert!(res.is_err(), "pre-cancelled request should terminate with error");
}

#[tokio::test]
#[ignore = "requires live CHAMP_OLLAMA_BASE_URL and CHAMP_OLLAMA_MODEL"]
async fn live_ollama_smoke_test() {
    let base_url = std::env::var("CHAMP_OLLAMA_BASE_URL").expect("CHAMP_OLLAMA_BASE_URL");
    let model = std::env::var("CHAMP_OLLAMA_MODEL").expect("CHAMP_OLLAMA_MODEL");
    let ep = LlmEndpoint {
        id: "live-ollama".into(),
        name: "Live Ollama".into(),
        kind: ProviderKind::Ollama,
        base_url,
        model: model.clone(),
        api_key: None,
        capabilities: detect_capabilities(ProviderKind::Ollama, &model, None),
    };
    let resp = chat_stream(
        &ep,
        &[json!({ "role": "user", "content": "Reply with OK" })],
        &[],
        None,
        None,
    )
    .await
    .expect("live ollama smoke");
    assert!(!resp.content.trim().is_empty());
}

#[tokio::test]
#[ignore = "requires live CHAMP_OPENAI_BASE_URL and CHAMP_OPENAI_MODEL"]
async fn live_openai_compat_smoke_test() {
    let base_url = std::env::var("CHAMP_OPENAI_BASE_URL").expect("CHAMP_OPENAI_BASE_URL");
    let model = std::env::var("CHAMP_OPENAI_MODEL").expect("CHAMP_OPENAI_MODEL");
    let api_key = std::env::var("CHAMP_OPENAI_API_KEY").ok();
    let ep = LlmEndpoint {
        id: "live-openai".into(),
        name: "Live OpenAI Compat".into(),
        kind: ProviderKind::OpenAiCompatible,
        base_url,
        model: model.clone(),
        api_key,
        capabilities: detect_capabilities(ProviderKind::OpenAiCompatible, &model, None),
    };
    let resp = chat_stream(
        &ep,
        &[json!({ "role": "user", "content": "Reply with OK" })],
        &[],
        None,
        None,
    )
    .await
    .expect("live openai compat smoke");
    assert!(!resp.content.trim().is_empty());
}
