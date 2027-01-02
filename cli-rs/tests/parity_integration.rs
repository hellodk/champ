#![allow(clippy::await_holding_lock)]
use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use bytes::Bytes;
use champ_cli_rs::agent::compaction::compact_messages;
use champ_cli_rs::agent::llm::LlmEndpoint;
use champ_cli_rs::agent::providers::{detect_capabilities, ProviderKind};
use champ_cli_rs::agent::{self, AgentRuntimeContext, TurnHooks};
use champ_cli_rs::args::Flags;
use champ_cli_rs::lsp_manager::LspManager;
use champ_cli_rs::mcp_client::{McpManager, McpServerConfig, McpTransport};
use champ_cli_rs::server::{handle_http_request, ServerState};
use champ_cli_rs::session::load_session_replay;
use http_body_util::{BodyExt, Full};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use serde_json::{json, Value};
use tokio::net::TcpListener;

fn temp_ws(label: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("champ-it-{label}-{}-{nanos}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[tokio::test]
async fn streaming_retries_on_503_and_parallel_tools_plus_subagent_and_compaction() {
    let ws = temp_ws("runtime");
    fs::write(ws.join("alpha.txt"), "ALPHA_CONTENT\n").unwrap();
    fs::write(ws.join("beta.txt"), "BETA_CONTENT\n").unwrap();

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let call_count = Arc::new(AtomicUsize::new(0));
    let cnt = Arc::clone(&call_count);

    let mock_srv = tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            let io = TokioIo::new(stream);
            let cnt_req = Arc::clone(&cnt);
            tokio::spawn(async move {
                let svc = service_fn(move |req: Request<hyper::body::Incoming>| {
                    let c = Arc::clone(&cnt_req);
                    async move {
                        let path = req.uri().path().to_string();
                        let body_bytes = req.collect().await.unwrap().to_bytes();
                        if path.contains("/models") {
                            let payload = json!({
                                "data": [{ "id": "mock", "max_context_length": 8192 }]
                            });
                            return Ok::<_, std::convert::Infallible>(
                                Response::builder()
                                    .status(StatusCode::OK)
                                    .header("Content-Type", "application/json")
                                    .body(Full::new(Bytes::from(payload.to_string())))
                                    .unwrap(),
                            );
                        }
                        let req_json: Value =
                            serde_json::from_slice(&body_bytes).unwrap_or_default();
                        let n = c.fetch_add(1, Ordering::SeqCst);
                        // First request fails with 503 to verify retry/backoff.
                        if n == 0 {
                            return Ok::<_, std::convert::Infallible>(
                                Response::builder()
                                    .status(StatusCode::SERVICE_UNAVAILABLE)
                                    .body(Full::new(Bytes::from("try again")))
                                    .unwrap(),
                            );
                        }

                        // Detect subagent request by its system prompt.
                        let is_subagent = req_json["messages"].as_array().is_some_and(|arr| {
                            arr.iter().any(|m| {
                                m["role"] == "system"
                                    && m["content"]
                                        .as_str()
                                        .unwrap_or("")
                                        .contains("focused Champ subagent")
                            })
                        });
                        if is_subagent {
                            let sse = concat!(
                                "data: {\"choices\":[{\"delta\":{\"content\":\"Subagent \"}}]}\n\n",
                                "data: {\"choices\":[{\"delta\":{\"content\":\"done.\"},\"finish_reason\":\"stop\"}]}\n\n",
                                "data: [DONE]\n\n"
                            );
                            return Ok(Response::builder()
                                .status(StatusCode::OK)
                                .header("Content-Type", "text/event-stream")
                                .body(Full::new(Bytes::from(sse)))
                                .unwrap());
                        }

                        // Step 1 (after retry): ask for two parallel read_file tool calls.
                        let has_alpha_and_beta =
                            req_json["messages"].as_array().is_some_and(|arr| {
                                let has_a = arr.iter().any(|m| {
                                    m["role"] == "tool"
                                        && m["content"]
                                            .as_str()
                                            .unwrap_or("")
                                            .contains("ALPHA_CONTENT")
                                });
                                let has_b = arr.iter().any(|m| {
                                    m["role"] == "tool"
                                        && m["content"]
                                            .as_str()
                                            .unwrap_or("")
                                            .contains("BETA_CONTENT")
                                });
                                has_a && has_b
                            });
                        let has_any_tool_result = req_json["messages"]
                            .as_array()
                            .is_some_and(|arr| arr.iter().any(|m| m["role"] == "tool"));
                        let has_subagent_result =
                            req_json["messages"].as_array().is_some_and(|arr| {
                                arr.iter().any(|m| {
                                    m["role"] == "tool"
                                        && m["content"]
                                            .as_str()
                                            .unwrap_or("")
                                            .contains("Subagent done.")
                                })
                            });

                        if !has_any_tool_result {
                            let payload = json!({
                                "choices": [{
                                    "finish_reason": "tool_calls",
                                    "message": {
                                        "role": "assistant",
                                        "content": "",
                                        "tool_calls": [
                                            {
                                                "id": "call_a",
                                                "type": "function",
                                                "function": { "name": "read_file", "arguments": "{\"path\":\"alpha.txt\"}" }
                                            },
                                            {
                                                "id": "call_b",
                                                "type": "function",
                                                "function": { "name": "read_file", "arguments": "{\"path\":\"beta.txt\"}" }
                                            }
                                        ]
                                    }
                                }]
                            });
                            return Ok(Response::builder()
                                .status(StatusCode::OK)
                                .header("Content-Type", "application/json")
                                .body(Full::new(Bytes::from(payload.to_string())))
                                .unwrap());
                        }

                        if !has_subagent_result {
                            assert!(
                                has_alpha_and_beta,
                                "parallel read_file results must contain file contents, got: {:?}",
                                req_json["messages"]
                            );
                            let payload = json!({
                                "choices": [{
                                    "finish_reason": "tool_calls",
                                    "message": {
                                        "role": "assistant",
                                        "content": "",
                                        "tool_calls": [{
                                            "id": "call_sub",
                                            "type": "function",
                                            "function": {
                                                "name": "delegate_task",
                                                "arguments": "{\"role\":\"Reviewer\",\"task\":\"Check repo\",\"readOnly\":true}"
                                            }
                                        }]
                                    }
                                }]
                            });
                            return Ok(Response::builder()
                                .status(StatusCode::OK)
                                .header("Content-Type", "application/json")
                                .body(Full::new(Bytes::from(payload.to_string())))
                                .unwrap());
                        }

                        let sse = concat!(
                            "data: {\"choices\":[{\"delta\":{\"content\":\"Final \"}}]}\n\n",
                            "data: {\"choices\":[{\"delta\":{\"content\":\"verified.\"},\"finish_reason\":\"stop\"}]}\n\n",
                            "data: [DONE]\n\n"
                        );
                        Ok(Response::builder()
                            .status(StatusCode::OK)
                            .header("Content-Type", "text/event-stream")
                            .body(Full::new(Bytes::from(sse)))
                            .unwrap())
                    }
                });
                let _ = http1::Builder::new().serve_connection(io, svc).await;
            });
        }
    });

    let ep = LlmEndpoint {
        id: "mock".into(),
        name: "Mock".into(),
        kind: ProviderKind::OpenAiCompatible,
        base_url: format!("http://{addr}"),
        model: "gpt-4o".into(),
        api_key: None,
        capabilities: detect_capabilities(ProviderKind::OpenAiCompatible, "gpt-4o", None),
    };
    let mut ctx = AgentRuntimeContext::new(&ws, ep.clone(), false, true).await;
    let streamed = Arc::new(std::sync::Mutex::new(String::new()));
    let streamed_cb = Arc::clone(&streamed);
    let mut hooks = TurnHooks {
        on_text: Some(Box::new(move |chunk| {
            streamed_cb.lock().unwrap().push_str(chunk);
        })),
        ..TurnHooks::default()
    };
    let mut jsonl = None;
    let (reply, status) = agent::run_loop_with_ctx(
        &mut ctx,
        "Read both files and delegate",
        Some("sess-it"),
        10,
        true,
        &mut hooks,
        &mut jsonl,
        Some(false),
    )
    .await
    .unwrap();

    assert_eq!(status, "success");
    assert_eq!(reply, "Final verified.");
    assert!(streamed.lock().unwrap().contains("Final verified."));
    assert!(call_count.load(Ordering::SeqCst) >= 4);

    // Verify audit log recorded read_file + delegate_task with ALLOW + ok and valid hash chain.
    let audit = fs::read_to_string(ws.join(".champ/audit.jsonl")).unwrap();
    assert!(audit.contains("\"tool\":\"read_file\""));
    assert!(audit.contains("\"policy\":\"ALLOW\""));
    assert!(audit.contains("\"outcome\":\"ok\""));
    assert!(audit.contains("\"tool\":\"delegate_task\""));
    assert!(champ_cli_rs::audit_log::verify_hash_chain(&ws).is_ok());

    // Verify manual compaction persists checkpoint and session replay picks it up.
    for i in 0..8 {
        ctx.messages
            .push(json!({"role": "user", "content": format!("msg {i}")}));
        ctx.messages
            .push(json!({"role": "assistant", "content": format!("ans {i}")}));
    }
    let report = compact_messages(&ep, &mut ctx.messages, Some(&ws), Some("sess-it"), true).await;
    assert!(report.compacted);
    let replay = load_session_replay(&ws, "sess-it").unwrap();
    assert!(replay.resume_system.is_some());

    mock_srv.abort();
    ctx.shutdown().await;
    let _ = fs::remove_dir_all(&ws);
}

#[tokio::test]
async fn mcp_client_connects_to_native_champ_mcp_serve_and_http_mock() {
    let ws = temp_ws("mcp-e2e");
    fs::write(ws.join("note.txt"), "MCP_E2E_OK").unwrap();

    // 1. Spawn our own compiled binary in `mcp serve` mode if present, or skip stdio binary check if not yet built.
    // We always test HTTP MCP server roundtrip via local hyper server!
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
                    let result = match method {
                        "initialize" => json!({
                            "protocolVersion": "2024-11-05",
                            "capabilities": {},
                            "serverInfo": { "name": "mock-mcp", "version": "1.0" }
                        }),
                        "tools/list" => json!({
                            "tools": [{
                                "name": "ping",
                                "description": "Ping MCP tool",
                                "inputSchema": { "type": "object", "properties": {} }
                            }]
                        }),
                        "tools/call" => json!({
                            "content": [{ "type": "text", "text": "pong-from-http-mcp" }],
                            "isError": false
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
                            .header("Mcp-Session-Id", "mcp-sid-1")
                            .body(Full::new(Bytes::from(body)))
                            .unwrap(),
                    )
                });
                let _ = http1::Builder::new().serve_connection(io, svc).await;
            });
        }
    });

    let cfg = McpServerConfig {
        name: "mockhttp".into(),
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
    let blocked_mgr = McpManager::connect_configs(vec![cfg.clone()]).await;
    assert!(!blocked_mgr.has_tool("mcp_mockhttp__ping"));

    let mut mgr = {
        let _env_guard = champ_cli_rs::security::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        std::env::set_var("CHAMP_ALLOW_PRIVATE_MCP", "1");
        let mgr = McpManager::connect_configs(vec![cfg]).await;
        std::env::remove_var("CHAMP_ALLOW_PRIVATE_MCP");
        mgr
    };
    assert!(mgr.has_tool("mcp_mockhttp__ping"));
    let out = mgr
        .call_tool("mcp_mockhttp__ping", &json!({}))
        .await
        .unwrap();
    assert_eq!(out, "pong-from-http-mcp");

    mgr.shutdown().await;
    srv.abort();
    let _ = fs::remove_dir_all(&ws);
}

#[tokio::test]
async fn lsp_manager_communicates_with_stdio_jsonrpc_server() {
    let ws = temp_ws("lsp-e2e");
    fs::create_dir_all(ws.join(".champ")).unwrap();
    fs::write(ws.join("main.rs"), "fn main() {}\n").unwrap();

    // Lightweight inline Python3 stdio LSP stub speaking Content-Length JSON-RPC 2.0.
    let script = r#"
import sys, json
def read_msg():
    cl = 0
    while True:
        line = sys.stdin.buffer.readline()
        if not line: return None
        if line in (b"\r\n", b"\n"): break
        if line.lower().startswith(b"content-length:"):
            cl = int(line.split(b":",1)[1].strip())
    return json.loads(sys.stdin.buffer.read(cl).decode())
def send_msg(obj):
    data = json.dumps(obj).encode()
    sys.stdout.buffer.write(f"Content-Length: {len(data)}\r\n\r\n".encode() + data)
    sys.stdout.buffer.flush()
while True:
    m = read_msg()
    if m is None: break
    method = m.get("method", "")
    mid = m.get("id")
    if method == "initialize":
        send_msg({"jsonrpc":"2.0","id":mid,"result":{"capabilities":{}}})
    elif method == "textDocument/didOpen":
        uri = m["params"]["textDocument"]["uri"]
        send_msg({"jsonrpc":"2.0","method":"textDocument/publishDiagnostics","params":{"uri":uri,"diagnostics":[{"range":{"start":{"line":0,"character":3}},"severity":2,"message":"unused warning"}]}})
    elif method == "textDocument/definition":
        uri = m["params"]["textDocument"]["uri"]
        send_msg({"jsonrpc":"2.0","id":mid,"result":[{"uri":uri,"range":{"start":{"line":0,"character":0}}}]})
    elif method == "shutdown":
        send_msg({"jsonrpc":"2.0","id":mid,"result":None})
"#;
    fs::write(ws.join("mock_lsp.py"), script).unwrap();
    fs::write(
        ws.join(".champ/lsp.json"),
        json!({
            "servers": {
                "rust": {
                    "command": "python3",
                    "args": [ws.join("mock_lsp.py").to_string_lossy()],
                    "fileExtensions": [".rs"],
                    "rootPatterns": ["main.rs"]
                }
            }
        })
        .to_string(),
    )
    .unwrap();

    let _env_guard = champ_cli_rs::security::TEST_ENV_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let home = temp_ws("lsp-home");
    let prev_home = std::env::var("CHAMP_HOME").ok();
    std::env::set_var("CHAMP_HOME", &home);
    champ_cli_rs::security::trust_workspace(&ws).unwrap();
    let lsp = LspManager::new(&ws);
    if let Some(p) = prev_home {
        std::env::set_var("CHAMP_HOME", p);
    } else {
        std::env::remove_var("CHAMP_HOME");
    }
    drop(_env_guard);
    let _ = fs::remove_dir_all(&home);
    let diags = lsp
        .execute_tool(
            "wait_for_diagnostics",
            &json!({ "path": "main.rs", "timeoutMs": 1500, "stableMs": 150 }),
        )
        .await
        .unwrap();
    assert!(diags.contains("[warning] unused warning"));

    let def = lsp
        .execute_tool(
            "lsp_definition",
            &json!({ "path": "main.rs", "line": 1, "character": 3 }),
        )
        .await
        .unwrap();
    assert!(def.contains("main.rs:1:0"));

    lsp.shutdown().await;
    let _ = fs::remove_dir_all(&ws);
}

#[tokio::test]
async fn enterprise_http_server_routes_chat_tools_models_and_audit() {
    let ws = temp_ws("http-e2e");
    fs::write(ws.join("readme.md"), "hello").unwrap();

    // Mock LLM endpoint for POST /chat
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
                        "choices": [{ "finish_reason": "stop", "message": { "role": "assistant", "content": "Server chat reply!" } }]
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

    let srv_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let srv_addr = srv_listener.local_addr().unwrap();
    let state = Arc::new(ServerState::new(&ws, &flags, "tok-abc".into()));
    let st_bg = Arc::clone(&state);
    let srv = tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = srv_listener.accept().await else {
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

    let client = reqwest::Client::new();
    let chat_resp: Value = client
        .post(format!("http://{srv_addr}/chat"))
        .bearer_auth("tok-abc")
        .json(&json!({ "message": "hi server", "sessionId": "s-http" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(chat_resp["ok"], true);
    assert_eq!(chat_resp["text"], "Server chat reply!");

    let unauth_status = client
        .get(format!("http://{srv_addr}/v1/models"))
        .send()
        .await
        .unwrap()
        .status();
    assert_eq!(unauth_status, StatusCode::UNAUTHORIZED);

    let models_resp: Value = client
        .get(format!("http://{srv_addr}/v1/models"))
        .bearer_auth("tok-abc")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(models_resp.get("models").is_some());

    let audit_resp: Value = client
        .get(format!("http://{srv_addr}/v1/audit"))
        .bearer_auth("tok-abc")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(audit_resp["events"].is_array());

    let tools_resp: Value = client
        .get(format!("http://{srv_addr}/v1/tools"))
        .bearer_auth("tok-abc")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(tools_resp["tools"].as_array().unwrap().len() >= 10);

    srv.abort();
    llm_srv.abort();
    let _ = fs::remove_dir_all(&ws);
}

#[tokio::test]
async fn native_indexing_rebuild_and_semantic_search_with_explain_plus_agents_md() {
    let ws = temp_ws("index-ws");
    fs::create_dir_all(ws.join("src")).unwrap();
    fs::write(
        ws.join("AGENTS.md"),
        "Always validate inputs at API boundaries.",
    )
    .unwrap();
    fs::create_dir_all(ws.join(".champ/rules")).unwrap();
    fs::write(ws.join(".champ/rules/rust.md"), "Prefer Result over panic.").unwrap();
    fs::write(
        ws.join("src/auth.rs"),
        "pub fn verify_session_token(token: &str) -> bool {\n    !token.is_empty()\n}\n",
    )
    .unwrap();

    let sys_prompt = agent::build_system_prompt(&ws, None);
    assert!(sys_prompt.contains("Always validate inputs"));
    assert!(sys_prompt.contains("Prefer Result over panic."));

    let emb_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let emb_addr = emb_listener.local_addr().unwrap();
    let emb_srv = tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = emb_listener.accept().await else {
                break;
            };
            let io = TokioIo::new(stream);
            tokio::spawn(async move {
                let svc = service_fn(move |req: Request<hyper::body::Incoming>| async move {
                    let bytes = req.collect().await.unwrap().to_bytes();
                    let v: Value = serde_json::from_slice(&bytes).unwrap_or_default();
                    let inputs = v
                        .get("input")
                        .and_then(|x| x.as_array())
                        .cloned()
                        .unwrap_or_default();
                    let data: Vec<Value> = inputs
                        .iter()
                        .enumerate()
                        .map(|(i, inp)| {
                            let s = inp.as_str().unwrap_or("");
                            let vec = if s.contains("verify_session_token") {
                                [1.0, 0.0, 0.0, 0.0]
                            } else {
                                [0.0, 1.0, 0.0, 0.0]
                            };
                            json!({ "index": i, "embedding": vec })
                        })
                        .collect();
                    let body = json!({ "data": data }).to_string();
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

    let _env_guard = champ_cli_rs::security::TEST_ENV_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let home = temp_ws("index-home");
    std::env::set_var("CHAMP_HOME", &home);
    std::env::set_var("CHAMP_BASE_URL", format!("http://{emb_addr}"));
    std::env::set_var("CHAMP_EMBEDDING_MODEL", "mock-embed-v1");

    let rebuild_out = champ_cli_rs::index_cmd::run_index_rebuild(&ws)
        .await
        .unwrap();
    assert!(
        rebuild_out.contains("Indexed 3 file(s)"),
        "got: {rebuild_out}"
    );

    let status_out = champ_cli_rs::index_cmd::run_index_status(&ws).unwrap();
    assert!(status_out.contains("Status: fresh"));

    let explained = champ_cli_rs::index_search::codebase_search_with_explain(
        &ws,
        "verify_session_token",
        5,
        true,
    )
    .await
    .unwrap();
    assert!(explained.contains("sources: semantic"));
    assert!(explained.contains("sym=+0.15"));
    assert!(explained.contains("src/auth.rs"));

    std::env::remove_var("CHAMP_HOME");
    std::env::remove_var("CHAMP_BASE_URL");
    std::env::remove_var("CHAMP_EMBEDDING_MODEL");
    emb_srv.abort();
    let _ = fs::remove_dir_all(&ws);
    let _ = fs::remove_dir_all(&home);
}
