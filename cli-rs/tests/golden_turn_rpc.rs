//! W-PARITY P.4 — replays `test/fixtures/parity/golden-turn-v1.json` against `champ --rpc`.

use std::io::{BufRead, BufReader, Read, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::net::TcpListener;

fn fixture_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../test/fixtures/parity/golden-turn-v1.json")
}

#[derive(Debug, Deserialize)]
struct GoldenTurnFixture {
    prompt_text: String,
    workspace_files: std::collections::HashMap<String, String>,
    expected_rpc_notifications: Vec<ExpectedNotification>,
    expected_prompt_result: ExpectedPromptResult,
}

#[derive(Debug, Deserialize)]
struct ExpectedNotification {
    method: String,
    params: Value,
}

#[derive(Debug, Deserialize)]
struct ExpectedPromptResult {
    status: String,
    text_contains: String,
}

fn temp_ws(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "champ-golden-turn-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

async fn start_golden_llm() -> (std::net::SocketAddr, tokio::task::JoinHandle<()>) {
    let calls = Arc::new(AtomicUsize::new(0));
    let calls_bg = Arc::clone(&calls);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            let io = TokioIo::new(stream);
            let calls = Arc::clone(&calls_bg);
            tokio::spawn(async move {
                let svc = service_fn(move |req: Request<hyper::body::Incoming>| {
                    let calls = Arc::clone(&calls);
                    async move {
                        let path = req.uri().path().to_string();
                        let body_bytes = req.collect().await.unwrap().to_bytes();
                        if path.contains("/models") {
                            let payload = json!({
                                "data": [{ "id": "llama3.2", "max_context_length": 8192 }]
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
                        let has_tool_result = req_json["messages"].as_array().is_some_and(|msgs| {
                            msgs.iter()
                                .any(|m| m["role"] == "tool" && m["content"].as_str().is_some())
                        });
                        let n = calls.fetch_add(1, Ordering::SeqCst);
                        let payload = if !has_tool_result && n == 0 {
                            json!({
                                "choices": [{
                                    "finish_reason": "tool_calls",
                                    "message": {
                                        "role": "assistant",
                                        "content": "Checking README",
                                        "tool_calls": [{
                                            "id": "tool-read-1",
                                            "type": "function",
                                            "function": {
                                                "name": "read_file",
                                                "arguments": "{\"path\":\"README.md\"}"
                                            }
                                        }]
                                    }
                                }]
                            })
                        } else {
                            json!({
                                "choices": [{
                                    "finish_reason": "stop",
                                    "message": {
                                        "role": "assistant",
                                        "content": "Done reviewing README."
                                    }
                                }]
                            })
                        };
                        Ok::<_, std::convert::Infallible>(
                            Response::builder()
                                .status(StatusCode::OK)
                                .header("Content-Type", "application/json")
                                .body(Full::new(Bytes::from(payload.to_string())))
                                .unwrap(),
                        )
                    }
                });
                let _ = http1::Builder::new().serve_connection(io, svc).await;
            });
        }
    });
    (addr, handle)
}

fn params_match(expected: &Value, actual: &Value) -> bool {
    let Some(exp_obj) = expected.as_object() else {
        return expected == actual;
    };
    let Some(act_obj) = actual.as_object() else {
        return false;
    };
    for (k, v) in exp_obj {
        if k == "text" {
            let exp_s = v.as_str().unwrap_or("");
            let act_s = act_obj.get(k).and_then(|x| x.as_str()).unwrap_or("");
            if !(exp_s.contains(act_s) || act_s.contains(exp_s)) {
                return false;
            }
            continue;
        }
        if act_obj.get(k) != Some(v) {
            return false;
        }
    }
    true
}

fn notification_sequence(
    lines: &[Value],
    expected: &[ExpectedNotification],
) -> Vec<(String, Value)> {
    let mut found = Vec::new();
    let mut cursor = 0usize;
    for exp in expected {
        let mut matched = None;
        while cursor < lines.len() {
            let line = &lines[cursor];
            cursor += 1;
            let Some(method) = line.get("method").and_then(|m| m.as_str()) else {
                continue;
            };
            if method != exp.method {
                continue;
            }
            let params = line.get("params").cloned().unwrap_or(json!({}));
            if params_match(&exp.params, &params) {
                matched = Some((method.to_string(), params));
                break;
            }
        }
        found.push(matched.expect("missing expected RPC notification"));
    }
    found
}

#[test]
fn golden_turn_v1_rpc_subprocess_matches_fixture() {
    let raw = std::fs::read_to_string(fixture_path()).expect("golden-turn-v1.json");
    let fixture: GoldenTurnFixture = serde_json::from_str(&raw).expect("parse golden turn");

    let rt = tokio::runtime::Runtime::new().expect("tokio runtime");
    let (llm_addr, llm_srv) = rt.block_on(start_golden_llm());

    let ws = temp_ws("rpc");
    for (rel, contents) in &fixture.workspace_files {
        let path = ws.join(rel);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(path, contents).unwrap();
    }

    let base_url = format!("http://{llm_addr}");
    let mut child = Command::new(env!("CARGO_BIN_EXE_champ"))
        .current_dir(&ws)
        .args([
            "--rpc",
            "-y",
            "--base-url",
            &base_url,
            "--model",
            "llama3.2",
        ])
        .env("CHAMP_TRUST_WORKSPACE", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn champ --rpc");

    let stdout = child.stdout.take().expect("stdout pipe");
    let stderr = child.stderr.take().expect("stderr pipe");
    let mut stdin = child.stdin.take().expect("stdin pipe");

    let err_reader = thread::spawn(move || {
        let mut buf = String::new();
        BufReader::new(stderr).read_to_string(&mut buf).ok();
        buf
    });

    let prompt_id = 1;
    let (done_tx, done_rx) = mpsc::channel::<Vec<Value>>();
    let reader = thread::spawn(move || {
        let mut lines = Vec::new();
        let reader = BufReader::new(stdout);
        for line in reader.lines().map_while(Result::ok) {
            if let Ok(v) = serde_json::from_str::<Value>(&line) {
                lines.push(v.clone());
                if v.get("id") == Some(&json!(prompt_id)) && v.get("ok") == Some(&json!(true)) {
                    let _ = done_tx.send(lines.clone());
                    break;
                }
            }
        }
        lines
    });

    writeln!(
        stdin,
        "{}",
        json!({
            "id": prompt_id,
            "method": "prompt",
            "params": { "text": fixture.prompt_text }
        })
    )
    .unwrap();
    stdin.flush().unwrap();

    let lines = done_rx
        .recv_timeout(Duration::from_secs(30))
        .expect("prompt reply timed out");
    drop(stdin);

    let status = child.wait().expect("wait champ");
    let _ = reader.join();
    let stderr_text = err_reader.join().expect("stderr reader");
    rt.block_on(async { llm_srv.abort() });
    let _ = std::fs::remove_dir_all(&ws);

    assert!(
        status.success(),
        "champ exited with {:?}, stderr={stderr_text}",
        status.code()
    );

    let reply = lines
        .iter()
        .find(|v| v.get("id") == Some(&json!(prompt_id)) && v.get("ok") == Some(&json!(true)))
        .expect("prompt RPC reply");
    let result = &reply["result"];
    let status_str = result["status"].as_str().unwrap_or("");
    assert!(
        status_str == fixture.expected_prompt_result.status || status_str == "completed",
        "unexpected prompt status {status_str:?}"
    );
    assert!(
        result["text"]
            .as_str()
            .unwrap_or("")
            .contains(&fixture.expected_prompt_result.text_contains),
        "reply text missing needle: {:?}",
        result["text"]
    );
    assert_eq!(result["aborted"], false);

    let seq = notification_sequence(&lines, &fixture.expected_rpc_notifications);
    let expected_methods: Vec<&str> = fixture
        .expected_rpc_notifications
        .iter()
        .map(|n| n.method.as_str())
        .collect();
    let actual_methods: Vec<&str> = seq.iter().map(|(m, _)| m.as_str()).collect();
    assert_eq!(
        actual_methods, expected_methods,
        "notification order mismatch; all lines: {lines:#?}"
    );

    for (i, exp) in fixture.expected_rpc_notifications.iter().enumerate() {
        let (_, params) = &seq[i];
        assert!(
            params_match(&exp.params, params),
            "params mismatch for {}: expected {:?}, got {:?}",
            exp.method,
            exp.params,
            params
        );
    }
}
