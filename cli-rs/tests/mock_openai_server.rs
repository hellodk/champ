//! Integration tests for the deterministic OpenAI-compatible mock server (#650).

#[path = "support/mock_openai.rs"]
mod mock_openai;

use mock_openai::{MockOpenAiServer, ScriptedResponse};
use serde_json::{json, Value};
use std::time::Duration;

#[tokio::test]
async fn models_and_text_completion_work_without_external_network() {
    let mut server = MockOpenAiServer::start(
        vec!["mock-coder-1".into()],
        vec![ScriptedResponse::Text {
            content: "hello from deterministic mock".into(),
            model: "mock-coder-1".into(),
            finish_reason: "stop".into(),
        }],
    )
    .await;

    let client = reqwest::Client::new();
    let models: Value = client
        .get(server.models_url())
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(models["data"][0]["id"], "mock-coder-1");

    let resp: Value = client
        .post(server.chat_completions_url())
        .bearer_auth("sk-secret-must-not-be-stored-12345")
        .json(&json!({
            "model": "mock-coder-1",
            "messages": [{ "role": "user", "content": "Say hi with sk-prompt-secret-999999" }]
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        resp["choices"][0]["message"]["content"],
        "hello from deterministic mock"
    );

    let captured = server.captured_requests();
    assert_eq!(captured.len(), 2);
    let chat = &captured[1];
    assert!(chat.had_auth_header);
    assert_eq!(chat.model.as_deref(), Some("mock-coder-1"));
    assert_eq!(chat.message_count, 1);
    let dbg = format!("{captured:?}");
    assert!(!dbg.contains("sk-secret-must-not-be-stored-12345"));
    assert!(!dbg.contains("sk-prompt-secret-999999"));

    server.shutdown();
}

#[tokio::test]
async fn streaming_tool_calls_malformed_and_error_responses() {
    let mut server = MockOpenAiServer::start_with_options(
        vec!["mock-coder-1".into()],
        vec![
            ScriptedResponse::StreamText {
                chunks: vec!["hel".into(), "lo".into()],
                model: "mock-coder-1".into(),
                delay_per_chunk: Duration::ZERO,
            },
            ScriptedResponse::StreamToolCall {
                id: "call_1".into(),
                name: "read_file".into(),
                arguments_chunks: vec!["{\"path\":".into(), "\"README.md\"}".into()],
                model: "mock-coder-1".into(),
            },
            ScriptedResponse::HttpError {
                status: 401,
                message: "invalid api key".into(),
            },
            ScriptedResponse::MalformedBody {
                raw: "{not valid json".into(),
            },
            ScriptedResponse::TruncatedStream {
                partial_chunk: "{\"choices\":[{\"delta\":{\"content\":\"cut\"}}]}".into(),
            },
        ],
        false,
    )
    .await;

    let client = reqwest::Client::new();
    let payload = json!({ "model": "mock-coder-1", "stream": true, "messages": [] });

    let sse = client
        .post(server.chat_completions_url())
        .json(&payload)
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(sse.contains("hel") && sse.contains("data: [DONE]"));

    let tool_sse = client
        .post(server.chat_completions_url())
        .json(&payload)
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(tool_sse.contains("read_file") && tool_sse.contains("README.md"));

    let err_res = client
        .post(server.chat_completions_url())
        .json(&payload)
        .send()
        .await
        .unwrap();
    assert_eq!(err_res.status(), 401);

    let malformed = client
        .post(server.chat_completions_url())
        .json(&payload)
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(serde_json::from_str::<Value>(&malformed).is_err());

    let truncated = client
        .post(server.chat_completions_url())
        .json(&payload)
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(!truncated.contains("[DONE]"));

    // Privacy mode disabled content storage completely.
    assert!(server
        .captured_requests()
        .iter()
        .all(|c| c.last_content_scrubbed.is_none()));

    server.shutdown();
}

#[tokio::test]
async fn delayed_response_supports_timeout_and_cancellation() {
    let mut server = MockOpenAiServer::start(
        vec!["mock-coder-1".into()],
        vec![ScriptedResponse::DelayedText {
            delay: Duration::from_secs(2),
            content: "too late".into(),
        }],
    )
    .await;

    let client = reqwest::Client::builder()
        .timeout(Duration::from_millis(80))
        .build()
        .unwrap();
    let res = client
        .post(server.chat_completions_url())
        .json(&json!({ "model": "mock-coder-1", "messages": [] }))
        .send()
        .await;
    assert!(res.is_err(), "expected request timeout");

    server.shutdown();
}

/// Separate opt-in Ollama smoke test path (never expands provider list).
#[tokio::test]
#[ignore = "requires local Ollama instance on 127.0.0.1:11434"]
async fn ollama_smoke_test_tags_endpoint() {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(2))
        .build()
        .unwrap();
    let res = client
        .get("http://127.0.0.1:11434/api/tags")
        .send()
        .await
        .expect("ollama reachable");
    assert!(res.status().is_success());
}
