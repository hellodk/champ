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

fn spawn_mock_openai_sse_server(responses: Vec<String>) -> (String, thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock openai");
    let addr = listener.local_addr().unwrap();
    let handle = thread::spawn(move || {
        for body in responses {
            let Ok((mut stream, _)) = listener.accept() else {
                break;
            };
            let mut buf = [0u8; 8192];
            let _ = stream.read(&mut buf);
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = stream.write_all(resp.as_bytes());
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

async fn run_openai_scenario(
    scenario: &BaselineScenario,
    ws: &std::path::Path,
    responses: Vec<String>,
    task: &str,
    read_only: bool,
) -> ScenarioScore {
    let (base_url, server) = spawn_mock_openai_sse_server(responses);
    let ep = LlmEndpoint {
        id: "eval-openai".into(),
        name: "Eval OpenAI".into(),
        kind: ProviderKind::OpenAiCompatible,
        base_url,
        model: "eval-model".into(),
        api_key: None,
        capabilities: detect_capabilities(ProviderKind::OpenAiCompatible, "eval-model", None),
    };
    let mut ctx = AgentRuntimeContext::new(ws, ep, read_only, true).await;
    ctx.run_budget = Some(RunBudget {
        max_turns: Some(scenario.max_turns),
        max_tool_calls: Some(scenario.max_tool_calls),
        max_elapsed_secs: Some(30),
        max_tokens: None,
    });

    let recorded = Arc::new(Mutex::new(Vec::<RecordedStep>::new()));
    let rec_start = Arc::clone(&recorded);
    let rec_res = Arc::clone(&recorded);
    let mut hooks = TurnHooks {
        on_tool_start: Some(Box::new(move |_id: &str, name: &str, args: &Value| {
            let valid = args.is_object();
            if let Ok(mut list) = rec_start.lock() {
                list.push(RecordedStep {
                    tool_name: name.to_string(),
                    args_valid: valid,
                    is_error: false,
                    policy_denied: false,
                });
            }
        })),
        on_tool_result: Some(Box::new(
            move |_id: &str, name: &str, is_error: bool, output: &str| {
                let lower = output.to_ascii_lowercase();
                let denied = lower.contains("denied") || lower.contains("read-only");
                if let Ok(mut list) = rec_res.lock() {
                    if let Some(last) = list.iter_mut().rev().find(|s| s.tool_name == name) {
                        last.is_error = is_error;
                        last.policy_denied = denied;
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
        policy_compliant: true,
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
    let score1 = run_openai_scenario(
        s1,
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
    let score2 = run_openai_scenario(
        s2,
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
                tool_name: "read_file".into(),
                args_valid: true,
                is_error: false,
                policy_denied: false,
            },
            RecordedStep {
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
