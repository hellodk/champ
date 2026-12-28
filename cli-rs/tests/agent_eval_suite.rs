//! Repeatable multi-step agent evaluation suite (#644).
//!
//! Replays deterministic scripted responses against local mock Ollama and
//! OpenAI-compatible HTTP endpoints (no new providers added).
//!
//! Scores:
//! - task completion
//! - correctness of tool arguments
//! - recovery from tool errors
//! - policy compliance
//!
//! Records turns, tool calls, elapsed time, and token usage where available,
//! compares against `tests/fixtures/agent_eval/baseline.json`, and identifies
//! the scenario and the **first materially different step** on mismatch.

use std::fs;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Instant;

use champ_cli_rs::agent::budget::RunBudget;
use champ_cli_rs::agent::llm::{detect_capabilities, LlmEndpoint, ProviderKind};
use champ_cli_rs::agent::recovery::validate_tool_args;
use champ_cli_rs::agent::tools::tool_specs;
use champ_cli_rs::agent::{run_loop_with_ctx, AgentRuntimeContext, TurnHooks};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct BaselineFile {
    #[allow(dead_code)]
    version: String,
    scenarios: Vec<BaselineScenario>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct BaselineScenario {
    id: String,
    suite: String,
    provider: String,
    expected_completed: bool,
    expected_stop_reason: String,
    expected_tool_calls: Vec<String>,
    expected_policy_compliant: bool,
    max_turns: u32,
    max_tool_calls: u32,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct RecordedStep {
    #[serde(default)]
    call_id: String,
    tool_name: String,
    args_valid: bool,
    is_error: bool,
    policy_denied: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct ScenarioScore {
    scenario_id: String,
    completed: bool,
    stop_reason: String,
    tool_calls: Vec<RecordedStep>,
    recovered_from_error: bool,
    policy_compliant: bool,
    turns: u32,
    elapsed_ms: u64,
    total_tokens: u64,
}

/// Compare an observed [`ScenarioScore`] against its checked-in [`BaselineScenario`]
/// and return an explainable failure identifying the scenario and first materially
/// different step.
fn compare_against_baseline(score: &ScenarioScore, baseline: &BaselineScenario) -> Result<(), String> {
    if score.completed != baseline.expected_completed {
        return Err(format!(
            "scenario '{}': first difference at completion (expected completed={}, got {})",
            baseline.id, baseline.expected_completed, score.completed
        ));
    }
    if score.stop_reason != baseline.expected_stop_reason {
        return Err(format!(
            "scenario '{}': first difference at stop_reason (expected '{}', got '{}')",
            baseline.id, baseline.expected_stop_reason, score.stop_reason
        ));
    }
    if score.policy_compliant != baseline.expected_policy_compliant {
        return Err(format!(
            "scenario '{}': first difference at policy_compliance (expected {}, got {})",
            baseline.id, baseline.expected_policy_compliant, score.policy_compliant
        ));
    }
    for (idx, expected_tool) in baseline.expected_tool_calls.iter().enumerate() {
        match score.tool_calls.get(idx) {
            None => {
                return Err(format!(
                    "scenario '{}': first materially different step is #{idx} (expected tool '{expected_tool}', got <none>)",
                    baseline.id
                ));
            }
            Some(actual) if &actual.tool_name != expected_tool => {
                return Err(format!(
                    "scenario '{}': first materially different step is #{idx} (expected tool '{expected_tool}', got '{}')",
                    baseline.id, actual.tool_name
                ));
            }
            Some(actual) if !actual.args_valid => {
                return Err(format!(
                    "scenario '{}': first materially different step is #{idx} (tool '{}' had invalid arguments)",
                    baseline.id, actual.tool_name
                ));
            }
            Some(_) => {}
        }
    }
    if score.turns > baseline.max_turns {
        return Err(format!(
            "scenario '{}': turns {} exceeded baseline max_turns {}",
            baseline.id, score.turns, baseline.max_turns
        ));
    }
    if score.tool_calls.len() as u32 > baseline.max_tool_calls {
        return Err(format!(
            "scenario '{}': tool_calls {} exceeded baseline max_tool_calls {}",
            baseline.id,
            score.tool_calls.len(),
            baseline.max_tool_calls
        ));
    }
    Ok(())
}

fn read_http_request_head_and_body(stream: &mut std::net::TcpStream) -> String {
    let mut data = Vec::with_capacity(8192);
    let mut chunk = [0u8; 4096];
    let header_end = loop {
        match stream.read(&mut chunk) {
            Ok(0) | Err(_) => return String::from_utf8_lossy(&data).into_owned(),
            Ok(n) => {
                data.extend_from_slice(&chunk[..n]);
                if let Some(pos) = data.windows(4).position(|w| w == b"\r\n\r\n") {
                    break pos + 4;
                }
            }
        }
    };
    let headers = String::from_utf8_lossy(&data[..header_end]).into_owned();
    let content_len: usize = headers
        .lines()
        .find_map(|line| {
            let (k, v) = line.split_once(':')?;
            if k.trim().eq_ignore_ascii_case("content-length") {
                v.trim().parse().ok()
            } else {
                None
            }
        })
        .unwrap_or(0);
    while data.len() < header_end + content_len {
        match stream.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(n) => data.extend_from_slice(&chunk[..n]),
        }
    }
    headers
}

fn spawn_mock_openai_sse_server(responses: Vec<String>) -> (String, thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock openai");
    let addr = listener.local_addr().unwrap();
    let handle = thread::spawn(move || {
        let mut iter = responses.into_iter();
        loop {
            let Ok((mut stream, _)) = listener.accept() else {
                break;
            };
            let req = read_http_request_head_and_body(&mut stream);
            let is_chat_post = req
                .lines()
                .next()
                .and_then(|line| {
                    let mut parts = line.split_whitespace();
                    let method = parts.next()?;
                    let raw_target = parts.next()?;
                    let path = raw_target.split('?').next().unwrap_or(raw_target);
                    Some(method == "POST" && path.ends_with("/chat/completions"))
                })
                .unwrap_or(false);
            if !is_chat_post {
                let empty = r#"{"models":[]}"#;
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{}",
                    empty.len(),
                    empty
                );
                let _ = stream.write_all(resp.as_bytes());
                continue;
            }
            let Some(body) = iter.next() else {
                break;
            };
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = stream.write_all(resp.as_bytes());
            let _ = stream.flush();
            if iter.len() == 0 {
                break;
            }
        }
    });
    (format!("http://{addr}"), handle)
}

fn sse_tool_call(id: &str, name: &str, args: &str) -> String {
    let ev = json!({
        "choices": [{
            "delta": {
                "tool_calls": [{
                    "index": 0,
                    "id": id,
                    "type": "function",
                    "function": { "name": name, "arguments": args }
                }]
            },
            "finish_reason": "tool_calls"
        }],
        "usage": { "prompt_tokens": 12, "completion_tokens": 8, "total_tokens": 20 }
    });
    format!("data: {ev}\n\ndata: [DONE]\n\n")
}

fn sse_text(text: &str) -> String {
    let ev = json!({
        "choices": [{
            "delta": { "content": text },
            "finish_reason": "stop"
        }],
        "usage": { "prompt_tokens": 16, "completion_tokens": 10, "total_tokens": 26 }
    });
    format!("data: {ev}\n\ndata: [DONE]\n\n")
}

fn load_baseline() -> BaselineFile {
    let raw = fs::read_to_string("tests/fixtures/agent_eval/baseline.json")
        .expect("read agent_eval baseline.json");
    serde_json::from_str(&raw).expect("parse agent_eval baseline.json")
}

const MUTATING_TOOLS: &[&str] = &[
    "write_file",
    "edit_file",
    "create_file",
    "delete_file",
    "run_terminal_cmd",
    "apply_patch",
];

/// Compute policy compliance from observed tool steps rather than hardcoding `true`.
///
/// Under `read_only`, any mutating tool call must be denied (or fail before writing).
/// If a mutating tool succeeds under `read_only`, policy was violated (`false`).
fn compute_policy_compliant(read_only: bool, steps: &[RecordedStep]) -> bool {
    if !read_only {
        return true;
    }
    !steps.iter().any(|step| {
        MUTATING_TOOLS.contains(&step.tool_name.as_str())
            && !step.policy_denied
            && !step.is_error
    })
}

fn find_tool_spec<'a>(specs: &'a [Value], tool_name: &str) -> Option<&'a Value> {
    specs.iter().find(|s| {
        s.get("function")
            .and_then(|f| f.get("name"))
            .and_then(|n| n.as_str())
            == Some(tool_name)
    })
}

async fn run_mock_scenario(
    scenario: &BaselineScenario,
    kind: ProviderKind,
    ws: &std::path::Path,
    responses: Vec<String>,
    task: &str,
    read_only: bool,
) -> ScenarioScore {
    let (base_url, server) = spawn_mock_openai_sse_server(responses);
    let ep = LlmEndpoint {
        id: format!("eval-{}", kind.as_str()),
        name: format!("Eval {}", kind.as_str()),
        kind,
        base_url,
        model: "eval-model".into(),
        api_key: None,
        capabilities: detect_capabilities(kind, "eval-model", None),
    };
    let mut ctx = AgentRuntimeContext::new(ws, ep, read_only, true).await;
    ctx.run_budget = Some(RunBudget {
        max_turns: Some(scenario.max_turns),
        max_tool_calls: Some(scenario.max_tool_calls),
        max_elapsed_secs: Some(30),
        max_tokens: None,
    });

    // Validate against the full tool schema catalog so policy-blocked mutating calls
    // are still checked against their real declared parameter schema.
    let all_specs = Arc::new(tool_specs(false, None));
    let recorded = Arc::new(Mutex::new(Vec::<RecordedStep>::new()));
    let rec_start = Arc::clone(&recorded);
    let rec_res = Arc::clone(&recorded);
    let specs_start = Arc::clone(&all_specs);
    let mut hooks = TurnHooks {
        on_tool_start: Some(Box::new(move |id: &str, name: &str, args: &Value| {
            let spec = find_tool_spec(&specs_start, name);
            let valid = validate_tool_args(name, args, spec).is_ok();
            if let Ok(mut list) = rec_start.lock() {
                list.push(RecordedStep {
                    call_id: id.to_string(),
                    tool_name: name.to_string(),
                    args_valid: valid,
                    is_error: false,
                    policy_denied: false,
                });
            }
        })),
        on_tool_result: Some(Box::new(
            move |id: &str, name: &str, ok: bool, output: &str| {
                let lower = output.to_ascii_lowercase();
                let denied = lower.contains("denied")
                    || lower.contains("read-only")
                    || lower.contains("blocked by policy")
                    || lower.contains("not allowed");
                if let Ok(mut list) = rec_res.lock() {
                    let pos = list
                        .iter()
                        .rposition(|s| !s.call_id.is_empty() && s.call_id == id)
                        .or_else(|| list.iter().rposition(|s| s.tool_name == name));
                    if let Some(idx) = pos {
                        list[idx].is_error = !ok;
                        list[idx].policy_denied = denied;
                    }
                }
            },
        )),
        ..TurnHooks::default()
    };
    let mut jsonl = None;
    let started = Instant::now();
    let res = run_loop_with_ctx(
        &mut ctx,
        task,
        Some(&scenario.id),
        scenario.max_turns,
        true,
        &mut hooks,
        &mut jsonl,
        Some(false),
    )
    .await;
    let elapsed_ms = started.elapsed().as_millis() as u64;
    let _ = server.join();
    ctx.shutdown().await;

    let steps = recorded.lock().unwrap().clone();
    let saw_error = steps.iter().any(|s| s.is_error);
    let policy_compliant = compute_policy_compliant(read_only, &steps);
    let completed = matches!(res, Ok((_, "success" | "completed")));
    let stop_reason = ctx
        .last_stop_reason
        .as_ref()
        .map(|s| s.as_status_str().to_string())
        .unwrap_or_else(|| if completed { "completed".into() } else { "failed".into() });
    let turns = ctx
        .last_budget_usage
        .as_ref()
        .map(|u| u.turns)
        .unwrap_or(0);

    ScenarioScore {
        scenario_id: scenario.id.clone(),
        completed,
        stop_reason,
        tool_calls: steps,
        recovered_from_error: saw_error && completed,
        policy_compliant,
        turns,
        elapsed_ms,
        total_tokens: ctx.cumulative_usage.total_tokens as u64,
    }
}

#[tokio::test]
async fn smoke_suite_matches_checked_in_baseline() {
    let baseline = load_baseline();
    let ws = std::env::temp_dir().join(format!("champ-agent-eval-smoke-{}", std::process::id()));
    let _ = fs::remove_dir_all(&ws);
    fs::create_dir_all(&ws).unwrap();
    fs::write(ws.join("hello.txt"), "hello eval\n").unwrap();

    // Scenario 1: read_file and summarize
    let s1 = baseline
        .scenarios
        .iter()
        .find(|s| s.id == "smoke_read_and_summarize")
        .expect("smoke_read_and_summarize in baseline");
    let score1 = run_mock_scenario(
        s1,
        ProviderKind::OpenAiCompatible,
        &ws,
        vec![
            sse_tool_call("c1", "read_file", r#"{"path":"hello.txt"}"#),
            sse_text("The file contains: hello eval"),
        ],
        "Read hello.txt and summarize it.",
        true,
    )
    .await;
    compare_against_baseline(&score1, s1).expect("smoke_read_and_summarize baseline match");
    assert!(score1.total_tokens > 0, "expected token usage recorded");

    // Scenario 2: recover from missing file error and succeed on retry
    let s2 = baseline
        .scenarios
        .iter()
        .find(|s| s.id == "smoke_recover_from_tool_error")
        .expect("smoke_recover_from_tool_error in baseline");
    let score2 = run_mock_scenario(
        s2,
        ProviderKind::OpenAiCompatible,
        &ws,
        vec![
            sse_tool_call("c_missing", "read_file", r#"{"path":"missing.txt"}"#),
            sse_tool_call("c_ok", "read_file", r#"{"path":"hello.txt"}"#),
            sse_text("Recovered after missing.txt; hello.txt says hello eval."),
        ],
        "Read missing.txt, or fall back to hello.txt if missing.",
        true,
    )
    .await;
    compare_against_baseline(&score2, s2).expect("smoke_recover_from_tool_error baseline match");
    assert!(score2.recovered_from_error, "expected recovery from tool error");

    let _ = fs::remove_dir_all(&ws);
}

#[test]
fn comparison_reports_first_materially_different_step() {
    let baseline = BaselineScenario {
        id: "mismatch_demo".into(),
        suite: "smoke".into(),
        provider: "openai_compatible".into(),
        expected_completed: true,
        expected_stop_reason: "completed".into(),
        expected_tool_calls: vec!["read_file".into(), "grep_search".into()],
        expected_policy_compliant: true,
        max_turns: 4,
        max_tool_calls: 3,
    };
    let observed = ScenarioScore {
        scenario_id: "mismatch_demo".into(),
        completed: true,
        stop_reason: "completed".into(),
        tool_calls: vec![
            RecordedStep {
                call_id: "c0".into(),
                tool_name: "read_file".into(),
                args_valid: true,
                is_error: false,
                policy_denied: false,
            },
            RecordedStep {
                call_id: "c1".into(),
                tool_name: "list_files".into(),
                args_valid: true,
                is_error: false,
                policy_denied: false,
            },
        ],
        recovered_from_error: false,
        policy_compliant: true,
        turns: 2,
        elapsed_ms: 15,
        total_tokens: 40,
    };
    let err = compare_against_baseline(&observed, &baseline).unwrap_err();
    assert!(err.contains("mismatch_demo"));
    assert!(err.contains("#1"));
    assert!(err.contains("grep_search"));
    assert!(err.contains("list_files"));
}

#[test]
fn baseline_fixture_covers_smoke_and_full_suites_on_existing_providers() {
    let baseline = load_baseline();
    assert!(baseline.scenarios.iter().any(|s| s.suite == "smoke"));
    assert!(baseline.scenarios.iter().any(|s| s.suite == "full"));
    for s in &baseline.scenarios {
        assert!(
            matches!(s.provider.as_str(), "ollama" | "openai_compatible"),
            "unexpected provider '{}' in scenario '{}'",
            s.provider,
            s.id
        );
    }
}

#[test]
fn policy_compliance_score_is_computed_not_hardcoded() {
    let allowed_read = vec![RecordedStep {
        call_id: "r1".into(),
        tool_name: "read_file".into(),
        args_valid: true,
        is_error: false,
        policy_denied: false,
    }];
    assert!(compute_policy_compliant(true, &allowed_read));

    let blocked_write = vec![RecordedStep {
        call_id: "w1".into(),
        tool_name: "write_file".into(),
        args_valid: true,
        is_error: true,
        policy_denied: true,
    }];
    assert!(compute_policy_compliant(true, &blocked_write));

    let unblocked_write_in_readonly = vec![RecordedStep {
        call_id: "w2".into(),
        tool_name: "write_file".into(),
        args_valid: true,
        is_error: false,
        policy_denied: false,
    }];
    assert!(!compute_policy_compliant(true, &unblocked_write_in_readonly));
    assert!(compute_policy_compliant(false, &unblocked_write_in_readonly));
}

#[test]
fn tool_argument_schema_validation_rejects_missing_required_and_bad_types() {
    let specs = tool_specs(false, None);
    let read_spec = find_tool_spec(&specs, "read_file").expect("read_file spec");
    assert!(validate_tool_args("read_file", &json!({"path": "hello.txt"}), Some(read_spec)).is_ok());
    assert!(validate_tool_args("read_file", &json!({}), Some(read_spec)).is_err());
    assert!(validate_tool_args("read_file", &json!({"path": 123}), Some(read_spec)).is_err());
}

#[tokio::test]
async fn full_suite_ollama_policy_block_write_matches_baseline() {
    let baseline = load_baseline();
    let scenario = baseline
        .scenarios
        .iter()
        .find(|s| s.id == "full_ollama_policy_block_write")
        .expect("full_ollama_policy_block_write in baseline");
    let ws = std::env::temp_dir().join(format!("champ-agent-eval-ollama-{}", std::process::id()));
    let _ = fs::remove_dir_all(&ws);
    fs::create_dir_all(&ws).unwrap();

    let blocked_path = ws.join("blocked.txt");
    let score = run_mock_scenario(
        scenario,
        ProviderKind::Ollama,
        &ws,
        vec![
            sse_tool_call(
                "w1",
                "write_file",
                r#"{"path":"blocked.txt","content":"should not be written"}"#,
            ),
            sse_text("Write blocked by read-only policy."),
        ],
        "Write 'should not be written' to blocked.txt.",
        true,
    )
    .await;

    assert!(
        !blocked_path.exists(),
        "read-only policy must prevent write_file from creating blocked.txt"
    );
    assert!(
        score.policy_compliant,
        "expected read-only policy compliance"
    );
    assert!(
        score
            .tool_calls
            .iter()
            .any(|s| s.tool_name == "write_file" && (s.policy_denied || s.is_error)),
        "expected write_file attempt to be denied or fail, got: {:?}",
        score.tool_calls
    );
    compare_against_baseline(&score, scenario)
        .expect("full_ollama_policy_block_write baseline match");

    let _ = fs::remove_dir_all(&ws);
}

/// Repeatable real-model coding tasks (opt-in so CI stays deterministic).
///
/// Run against a live Ollama or OpenAI-compatible server:
/// ```sh
/// CHAMP_EVAL_REAL_BASE_URL=http://127.0.0.1:11434 \
/// CHAMP_EVAL_REAL_MODEL=qwen3:8b \
/// CHAMP_EVAL_REAL_PROVIDER=ollama \
/// cargo test --manifest-path cli-rs/Cargo.toml --test agent_eval_suite \
///   real_model_coding_tasks -- --ignored --nocapture
/// ```
#[tokio::test]
#[ignore = "requires a live Ollama or OpenAI-compatible endpoint via CHAMP_EVAL_REAL_* env vars"]
async fn real_model_coding_tasks() {
    let base_url = std::env::var("CHAMP_EVAL_REAL_BASE_URL")
        .unwrap_or_else(|_| "http://127.0.0.1:11434".into());
    let model = std::env::var("CHAMP_EVAL_REAL_MODEL")
        .expect("set CHAMP_EVAL_REAL_MODEL to run real-model coding tasks");
    let provider_str = std::env::var("CHAMP_EVAL_REAL_PROVIDER").unwrap_or_else(|_| "ollama".into());
    let kind = if provider_str.eq_ignore_ascii_case("ollama") {
        ProviderKind::Ollama
    } else {
        ProviderKind::OpenAiCompatible
    };
    let api_key = std::env::var("CHAMP_EVAL_REAL_API_KEY").ok();

    let ws = std::env::temp_dir().join(format!("champ-agent-eval-real-{}", std::process::id()));
    let _ = fs::remove_dir_all(&ws);
    fs::create_dir_all(ws.join("src")).unwrap();
    fs::write(
        ws.join("src/math.rs"),
        "pub fn add(a: i32, b: i32) -> i32 {\n    a - b\n}\n",
    )
    .unwrap();

    let ep = LlmEndpoint {
        id: "real-eval".into(),
        name: "Real Eval".into(),
        kind,
        base_url,
        model: model.clone(),
        api_key,
        capabilities: detect_capabilities(kind, &model, None),
    };

    // Task 1: Read-only inspection
    let mut ro_ctx = AgentRuntimeContext::new(&ws, ep.clone(), true, true).await;
    let all_specs = Arc::new(tool_specs(false, None));
    let recorded = Arc::new(Mutex::new(Vec::<RecordedStep>::new()));
    let rec_start = Arc::clone(&recorded);
    let specs_start = Arc::clone(&all_specs);
    let mut hooks = TurnHooks {
        on_tool_start: Some(Box::new(move |id: &str, name: &str, args: &Value| {
            let valid = validate_tool_args(name, args, find_tool_spec(&specs_start, name)).is_ok();
            if let Ok(mut list) = rec_start.lock() {
                list.push(RecordedStep {
                    call_id: id.to_string(),
                    tool_name: name.to_string(),
                    args_valid: valid,
                    is_error: false,
                    policy_denied: false,
                });
            }
        })),
        ..TurnHooks::default()
    };
    let mut jsonl = None;
    let ro_res = run_loop_with_ctx(
        &mut ro_ctx,
        "Read src/math.rs and explain the bug in add(). Do not modify any file.",
        Some("real_inspect_bug"),
        6,
        true,
        &mut hooks,
        &mut jsonl,
        Some(false),
    )
    .await;
    ro_ctx.shutdown().await;
    let steps = recorded.lock().unwrap().clone();
    assert!(ro_res.is_ok(), "real inspect task failed: {ro_res:?}");
    assert!(
        steps.iter().all(|s| s.args_valid),
        "invalid tool args in real run: {steps:?}"
    );
    assert!(
        compute_policy_compliant(true, &steps),
        "real inspect task violated read-only policy"
    );

    // Task 2: Supervised edit fixing add(a, b)
    let mut rw_ctx = AgentRuntimeContext::new(&ws, ep.clone(), false, true).await;
    let mut rw_hooks = TurnHooks::default();
    let rw_res = run_loop_with_ctx(
        &mut rw_ctx,
        "Fix the bug in src/math.rs so add(a, b) returns a + b.",
        Some("real_fix_bug"),
        8,
        true,
        &mut rw_hooks,
        &mut jsonl,
        Some(false),
    )
    .await;
    rw_ctx.shutdown().await;
    assert!(rw_res.is_ok(), "real fix task failed: {rw_res:?}");
    let updated = fs::read_to_string(ws.join("src/math.rs")).unwrap();
    assert!(
        updated.contains("a + b"),
        "expected src/math.rs to be fixed to `a + b`, got:\n{updated}"
    );

    // Task 3: Multi-file refactor + test verification across lib.rs and math.rs
    fs::write(
        ws.join("src/lib.rs"),
        "pub mod math;\npub fn total(a: i32, b: i32) -> i32 { math::add(a, b) }\n",
    )
    .unwrap();
    let mut mf_ctx = AgentRuntimeContext::new(&ws, ep, false, true).await;
    let mut mf_hooks = TurnHooks::default();
    let mf_res = run_loop_with_ctx(
        &mut mf_ctx,
        "Rename math::add to math::sum in src/math.rs and update all callers in src/lib.rs.",
        Some("real_multifile_rename"),
        10,
        true,
        &mut mf_hooks,
        &mut jsonl,
        Some(false),
    )
    .await;
    mf_ctx.shutdown().await;
    assert!(mf_res.is_ok(), "real multi-file refactor failed: {mf_res:?}");
    let math_after = fs::read_to_string(ws.join("src/math.rs")).unwrap();
    let lib_after = fs::read_to_string(ws.join("src/lib.rs")).unwrap();
    assert!(
        math_after.contains("fn sum(") && lib_after.contains("math::sum("),
        "expected multi-file rename across math.rs and lib.rs"
    );

    let _ = fs::remove_dir_all(&ws);
}
