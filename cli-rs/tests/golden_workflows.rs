//! Golden end-to-end workflow scenarios using deterministic fixtures (#651).
//!
//! Scenarios assert structured outcomes and user-visible transcript states
//! rather than brittle incidental formatting. Updating expected outcomes
//! requires an intentional reviewed change in this file.

#[path = "support/mock_openai.rs"]
mod mock_openai;

use champ_cli_rs::agent::tool_preview::{
    build_tool_preview, request_tool_approval, ApprovalRequest,
};
use champ_cli_rs::agent::tools::execute;
use champ_cli_rs::cancel::CancelHandle;
use mock_openai::{MockOpenAiServer, ScriptedResponse};
use serde_json::{json, Value};
use std::fs;
use std::path::PathBuf;
use std::time::Duration;

fn temp_ws(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("champ-golden-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[tokio::test]
async fn scenario_basic_tool_cycle_and_file_edit_verify() {
    let scenario = "basic_tool_cycle_file_edit_verify";
    let ws = temp_ws(scenario);
    fs::write(ws.join("hello.txt"), "old value\n").unwrap();

    let mut server = MockOpenAiServer::start(
        vec!["mock-model".into()],
        vec![
            ScriptedResponse::ToolCall {
                id: "tc_1".into(),
                name: "edit_file".into(),
                arguments_json: json!({
                    "path": "hello.txt",
                    "old_string": "old value",
                    "new_string": "new value"
                })
                .to_string(),
                model: "mock-model".into(),
            },
            ScriptedResponse::Text {
                content: "Updated hello.txt successfully.".into(),
                model: "mock-model".into(),
                finish_reason: "stop".into(),
            },
        ],
    )
    .await;

    let client = reqwest::Client::new();
    let step1: Value = client
        .post(server.chat_completions_url())
        .json(&json!({
            "model": "mock-model",
            "messages": [{ "role": "user", "content": "Update hello.txt" }]
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();

    let call = &step1["choices"][0]["message"]["tool_calls"][0];
    assert_eq!(
        call["function"]["name"], "edit_file",
        "{scenario}: step 1 tool name"
    );
    let args: Value =
        serde_json::from_str(call["function"]["arguments"].as_str().unwrap()).unwrap();

    let mut pending = Vec::new();
    let outcome = execute(
        &ws,
        "edit_file",
        &args,
        true,
        false,
        None,
        &mut pending,
        None,
    )
    .await;
    assert!(
        outcome.is_ok(),
        "{scenario}: step 2 edit_file failed: {outcome:?}"
    );
    assert_eq!(
        fs::read_to_string(ws.join("hello.txt")).unwrap(),
        "new value\n",
        "{scenario}: step 3 disk verification mismatch"
    );

    let step2: Value = client
        .post(server.chat_completions_url())
        .json(&json!({
            "model": "mock-model",
            "messages": [
                { "role": "user", "content": "Update hello.txt" },
                { "role": "tool", "tool_call_id": "tc_1", "content": outcome.unwrap() }
            ]
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(
        step2["choices"][0]["message"]["content"]
            .as_str()
            .unwrap()
            .contains("Updated hello.txt"),
        "{scenario}: step 4 final assistant message mismatch"
    );

    server.shutdown();
    let _ = fs::remove_dir_all(&ws);
}

#[tokio::test]
async fn scenario_failed_tool_recovery_missing_file() {
    let scenario = "failed_tool_recovery";
    let ws = temp_ws(scenario);
    let mut pending = Vec::new();

    let missing = execute(
        &ws,
        "read_file",
        &json!({ "path": "does-not-exist.rs" }),
        true,
        false,
        None,
        &mut pending,
        None,
    )
    .await;
    assert!(
        missing.is_err(),
        "{scenario}: expected read_file on missing path to fail"
    );

    // Recovery: create the file and re-read.
    let wrote = execute(
        &ws,
        "write_file",
        &json!({ "path": "recovered.rs", "content": "fn main() {}\n" }),
        true,
        false,
        None,
        &mut pending,
        None,
    )
    .await;
    assert!(
        wrote.is_ok(),
        "{scenario}: recovery write_file failed: {wrote:?}"
    );

    let read_back = execute(
        &ws,
        "read_file",
        &json!({ "path": "recovered.rs" }),
        true,
        false,
        None,
        &mut pending,
        None,
    )
    .await
    .expect("{scenario}: recovery read_file failed");
    assert!(read_back.contains("fn main() {}"));

    let _ = fs::remove_dir_all(&ws);
}

#[tokio::test]
async fn scenario_approval_denial_and_preview_consistency() {
    let scenario = "approval_denial";
    let ws = temp_ws(scenario);
    let args = json!({ "path": "guarded.txt", "content": "approved bytes\n" });
    let preview = build_tool_preview(&ws, "write_file", &args);
    let req = ApprovalRequest::new("write_file", &args, "policy requires approval", preview);

    let mut deny_cb = |_r: &ApprovalRequest| false;
    let denied = request_tool_approval(false, Some(&mut deny_cb), &req);
    assert!(!denied, "{scenario}: denied approval must not approve");

    let mut pending = Vec::new();
    let res = execute(
        &ws,
        "write_file",
        &args,
        false,
        false,
        Some(&mut deny_cb),
        &mut pending,
        None,
    )
    .await;
    assert!(res.is_err(), "{scenario}: denied tool execution must fail");
    assert!(
        !ws.join("guarded.txt").exists(),
        "{scenario}: denied tool must not touch disk"
    );

    let mut allow_cb = |r: &ApprovalRequest| {
        assert_eq!(r.tool_name, "write_file");
        true
    };
    let approved = request_tool_approval(false, Some(&mut allow_cb), &req);
    assert!(approved, "{scenario}: approved callback must succeed");

    let _ = fs::remove_dir_all(&ws);
}

#[tokio::test]
async fn scenario_malformed_model_response_and_cancellation() {
    let scenario = "malformed_and_cancel";
    let mut server = MockOpenAiServer::start(
        vec!["mock-model".into()],
        vec![
            ScriptedResponse::MalformedBody {
                raw: "{\"choices\": broken".into(),
            },
            ScriptedResponse::DelayedText {
                delay: Duration::from_secs(5),
                content: "never".into(),
            },
        ],
    )
    .await;

    let client = reqwest::Client::new();
    let raw = client
        .post(server.chat_completions_url())
        .json(&json!({ "model": "mock-model", "messages": [] }))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(
        serde_json::from_str::<Value>(&raw).is_err(),
        "{scenario}: expected malformed JSON response"
    );

    let handle = CancelHandle::new();
    let child = handle.child();
    let handle_clone = handle.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(30)).await;
        handle_clone.cancel();
    });
    let cancelled = tokio::select! {
        _ = child.cancelled() => true,
        _ = client.post(server.chat_completions_url()).json(&json!({"model": "mock-model", "messages": []})).send() => false,
    };
    assert!(
        cancelled,
        "{scenario}: expected cancellation to interrupt delayed request"
    );

    server.shutdown();
}
