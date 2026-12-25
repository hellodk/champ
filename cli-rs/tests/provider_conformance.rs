//! Provider Conformance Test Suite.
//!
//! Verifies that OpenAI, Anthropic, and Gemini adapters in `agent::llm::chat_stream`
//! satisfy the same streaming, tool-call, auth-failure, and cancellation contract
//! against a local wire-mocked HTTP/SSE server.

use std::convert::Infallible;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use bytes::Bytes;
use http_body_util::Full;
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use serde_json::json;
use tokio::net::TcpListener;

use champ_cli_rs::agent::llm::{chat_stream, LlmEndpoint, ModelCapabilities, ProviderKind};

async fn spawn_mock_provider(
    status: StatusCode,
    content_type: &'static str,
    body: &'static str,
) -> (SocketAddr, tokio::task::JoinHandle<()>) {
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
                    let resp = Response::builder()
                        .status(status)
                        .header("content-type", content_type)
                        .body(Full::new(Bytes::from_static(body.as_bytes())))
                        .unwrap();
                    Ok::<_, Infallible>(resp)
                });
                let _ = http1::Builder::new().serve_connection(io, svc).await;
            });
        }
    });
    (addr, handle)
}

fn make_endpoint(kind: ProviderKind, addr: SocketAddr, model: &str) -> LlmEndpoint {
    LlmEndpoint {
        id: format!("mock-{}", kind.as_str()),
        name: format!("Mock {}", kind.as_str()),
        kind,
        base_url: format!("http://{addr}"),
        model: model.to_string(),
        api_key: Some("test-key".into()),
        capabilities: ModelCapabilities::default(),
    }
}

#[tokio::test]
async fn conformance_openai_streams_text_and_tool_calls() {
    let sse = concat!(
        "data: {\"choices\":[{\"delta\":{\"content\":\"Hello \"}}]}\n\n",
        "data: {\"choices\":[{\"delta\":{\"content\":\"OpenAI\",\"tool_calls\":[{\"index\":0,\"id\":\"call_1\",\"type\":\"function\",\"function\":{\"name\":\"read_file\",\"arguments\":\"{\\\"path\\\":\\\"a.rs\\\"}\"}}]},\"finish_reason\":\"tool_calls\"}]}\n\n",
        "data: [DONE]\n\n"
    );
    let (addr, srv) = spawn_mock_provider(StatusCode::OK, "text/event-stream", sse).await;
    let ep = make_endpoint(ProviderKind::OpenAi, addr, "gpt-4.1");
    let msgs = vec![json!({"role": "user", "content": "hi"})];

    let mut deltas = String::new();
    let mut cb = |chunk: &str| deltas.push_str(chunk);
    let resp = chat_stream(&ep, &msgs, &[], Some(&mut cb), None)
        .await
        .expect("openai conformance should succeed");

    assert_eq!(deltas, "Hello OpenAI");
    assert_eq!(resp.content, "Hello OpenAI");
    assert_eq!(resp.tool_calls.len(), 1);
    assert_eq!(resp.tool_calls[0].name, "read_file");
    srv.abort();
}

#[tokio::test]
async fn conformance_anthropic_streams_text_and_tool_use() {
    let sse = concat!(
        "event: content_block_delta\n",
        "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"Hello Claude\"}}\n\n",
        "event: content_block_start\n",
        "data: {\"type\":\"content_block_start\",\"index\":1,\"content_block\":{\"type\":\"tool_use\",\"id\":\"toolu_1\",\"name\":\"read_file\",\"input\":{}}}\n\n",
        "event: content_block_delta\n",
        "data: {\"type\":\"content_block_delta\",\"index\":1,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{\\\"path\\\":\\\"b.rs\\\"}\"}}\n\n",
        "event: message_delta\n",
        "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"tool_use\"}}\n\n",
        "event: message_stop\n",
        "data: {\"type\":\"message_stop\"}\n\n"
    );
    let (addr, srv) = spawn_mock_provider(StatusCode::OK, "text/event-stream", sse).await;
    let ep = make_endpoint(ProviderKind::Anthropic, addr, "claude-3-7-sonnet-latest");
    let msgs = vec![json!({"role": "user", "content": "hi"})];

    let mut deltas = String::new();
    let mut cb = |chunk: &str| deltas.push_str(chunk);
    let resp = chat_stream(&ep, &msgs, &[], Some(&mut cb), None)
        .await
        .expect("anthropic conformance should succeed");

    assert_eq!(deltas, "Hello Claude");
    assert_eq!(resp.tool_calls.len(), 1);
    assert_eq!(resp.tool_calls[0].name, "read_file");
    assert!(resp.tool_calls[0].arguments.contains("b.rs"));
    srv.abort();
}

#[tokio::test]
async fn conformance_gemini_streams_text_and_function_call() {
    let sse = concat!(
        "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"Hello Gemini\"},{\"functionCall\":{\"name\":\"read_file\",\"args\":{\"path\":\"c.rs\"}}}]},\"finishReason\":\"STOP\"}]}\n\n"
    );
    let (addr, srv) = spawn_mock_provider(StatusCode::OK, "text/event-stream", sse).await;
    let ep = make_endpoint(ProviderKind::Gemini, addr, "gemini-2.5-pro");
    let msgs = vec![json!({"role": "user", "content": "hi"})];

    let mut deltas = String::new();
    let mut cb = |chunk: &str| deltas.push_str(chunk);
    let resp = chat_stream(&ep, &msgs, &[], Some(&mut cb), None)
        .await
        .expect("gemini conformance should succeed");

    assert_eq!(deltas, "Hello Gemini");
    assert_eq!(resp.tool_calls.len(), 1);
    assert_eq!(resp.tool_calls[0].name, "read_file");
    assert!(resp.tool_calls[0].arguments.contains("c.rs"));
    srv.abort();
}

#[tokio::test]
async fn conformance_all_providers_surface_auth_401_and_respect_cancellation() {
    let (addr, srv) = spawn_mock_provider(
        StatusCode::UNAUTHORIZED,
        "application/json",
        r#"{"error":{"message":"invalid api key"}}"#,
    )
    .await;
    let msgs = vec![json!({"role": "user", "content": "hi"})];

    for (kind, model) in [
        (ProviderKind::OpenAi, "gpt-4.1"),
        (ProviderKind::Anthropic, "claude-3-7-sonnet-latest"),
        (ProviderKind::Gemini, "gemini-2.5-pro"),
    ] {
        let ep = make_endpoint(kind, addr, model);
        let err = chat_stream(&ep, &msgs, &[], None, None)
            .await
            .expect_err("401 should fail");
        assert!(
            err.contains("401"),
            "{}: expected 401 in '{err}'",
            kind.as_str()
        );

        let abort = Arc::new(AtomicBool::new(true));
        abort.store(true, Ordering::SeqCst);
        let cancelled = chat_stream(&ep, &msgs, &[], None, Some(abort.as_ref()))
            .await
            .expect_err("pre-cancelled should abort");
        assert_eq!(cancelled, "aborted");
    }
    srv.abort();
}
