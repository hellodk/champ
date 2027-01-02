//! Agent execution harness, environment-driven live configuration, and
//! deterministic local mock OpenAI-compatible server for CI smoke runs (#799).

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Instant;

use champ_cli_rs::agent::budget::RunBudget;
use champ_cli_rs::agent::llm::{detect_capabilities, LlmEndpoint, ProviderKind};
use champ_cli_rs::agent::{run_loop_with_ctx, AgentRuntimeContext, TurnHooks};
use serde_json::{json, Value};

use super::grader::{grade_workspace, seed_workspace, IsolatedWorkspace};
use super::types::{
    compute_cache_hit_ratio, default_report_path, estimate_task_cost_usd, ratio,
    CostEstimateInput, EvalRunReport, EvalTask, ProviderClass, TaskEvalResult,
};

const EDIT_TOOLS: &[&str] = &[
    "edit_file",
    "write_file",
    "apply_hunks",
    "apply_patch",
    "create_file",
    "delete_file",
];

#[derive(Debug, Clone)]
pub struct EvalConfig {
    pub live: bool,
    pub provider_enum: ProviderKind,
    pub provider_class: ProviderClass,
    pub model: String,
    pub base_url: String,
    pub api_key: Option<String>,
    pub task_filter: Option<String>,
    pub report_path: PathBuf,
    pub max_turns_override: Option<u32>,
}

impl EvalConfig {
    /// Load configuration from `CHAMP_EVAL_*` environment variables (with provider-standard
    /// API key fallbacks when `CHAMP_EVAL_API_KEY` is unset).
    pub fn from_env() -> Self {
        let live = std::env::var("CHAMP_EVAL_LIVE")
            .ok()
            .is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes"));
        let provider_raw = std::env::var("CHAMP_EVAL_PROVIDER")
            .unwrap_or_else(|_| "openai".to_string());
        let provider_enum = ProviderKind::parse(&provider_raw);
        let base_url = std::env::var("CHAMP_EVAL_BASE_URL")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| provider_enum.default_base_url().to_string());
        let model = std::env::var("CHAMP_EVAL_MODEL")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| default_model_for_provider(provider_enum).to_string());
        let api_key = std::env::var("CHAMP_EVAL_API_KEY")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| fallback_api_key_for_provider(provider_enum));
        let task_filter = std::env::var("CHAMP_EVAL_TASKS")
            .ok()
            .filter(|s| !s.trim().is_empty());
        let provider_class = ProviderClass::classify(provider_enum, &base_url);
        let report_path = std::env::var("CHAMP_EVAL_REPORT_PATH")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| default_report_path(provider_enum.as_str(), &model));
        let max_turns_override = std::env::var("CHAMP_EVAL_MAX_TURNS")
            .ok()
            .and_then(|s| s.parse::<u32>().ok())
            .filter(|&n| n > 0);

        Self {
            live,
            provider_enum,
            provider_class,
            model,
            base_url,
            api_key,
            task_filter,
            report_path,
            max_turns_override,
        }
    }

    pub fn endpoint(&self) -> LlmEndpoint {
        LlmEndpoint {
            id: format!("coding-eval-{}", self.provider_enum.as_str()),
            name: format!("Coding Eval ({})", self.provider_enum.as_str()),
            kind: self.provider_enum,
            base_url: self.base_url.clone(),
            model: self.model.clone(),
            api_key: self.api_key.clone(),
            capabilities: detect_capabilities(self.provider_enum, &self.model, None),
        }
    }
}

fn default_model_for_provider(kind: ProviderKind) -> &'static str {
    match kind {
        ProviderKind::OpenAi | ProviderKind::AzureOpenAi => "gpt-4.1",
        ProviderKind::Anthropic | ProviderKind::Bedrock => "claude-sonnet-4-20250514",
        ProviderKind::Gemini | ProviderKind::VertexAi => "gemini-2.5-pro",
        ProviderKind::Ollama | ProviderKind::Vllm | ProviderKind::LlamaCpp => "qwen2.5-coder:14b",
        ProviderKind::OpenAiCompatible => "qwen2.5-coder:14b",
    }
}

fn fallback_api_key_for_provider(kind: ProviderKind) -> Option<String> {
    let key_var = match kind {
        ProviderKind::OpenAi | ProviderKind::AzureOpenAi => "OPENAI_API_KEY",
        ProviderKind::Anthropic => "ANTHROPIC_API_KEY",
        ProviderKind::Gemini => "GEMINI_API_KEY",
        _ => return None,
    };
    std::env::var(key_var).ok().filter(|s| !s.trim().is_empty())
}

/// Filter tasks by comma-separated tokens matching task ID, language (`rust|typescript|python`),
/// or category (`bug_fix|refactor|feature`).
pub fn filter_tasks(tasks: &[EvalTask], filter: Option<&str>) -> Vec<EvalTask> {
    let Some(raw) = filter.map(str::trim).filter(|s| !s.is_empty()) else {
        return tasks.to_vec();
    };
    let tokens: Vec<String> = raw
        .split(',')
        .map(|t| t.trim().to_ascii_lowercase())
        .filter(|t| !t.is_empty())
        .collect();
    if tokens.is_empty() {
        return tasks.to_vec();
    }
    tasks
        .iter()
        .copied()
        .filter(|task| {
            let id = task.id.to_ascii_lowercase();
            let lang = task.language.as_str();
            let cat = task.category.as_str();
            tokens
                .iter()
                .any(|tok| tok == &id || tok == lang || tok == cat || id.starts_with(tok))
        })
        .collect()
}

#[derive(Default)]
struct ToolMetricsState {
    total_tool_calls: u32,
    edit_tool_calls: u32,
    edit_tool_failures: u32,
    call_is_edit: HashMap<String, bool>,
}

fn is_edit_tool(name: &str) -> bool {
    EDIT_TOOLS.contains(&name)
}

/// Execute a single [`EvalTask`] against a real or mock [`LlmEndpoint`] using Champ's
/// full `AgentRuntimeContext` + `run_loop_with_ctx` agent loop and grade the workspace.
pub async fn run_task_against_endpoint(
    task: &EvalTask,
    ep: &LlmEndpoint,
    provider_class: ProviderClass,
    max_turns_override: Option<u32>,
) -> TaskEvalResult {
    let started = Instant::now();
    let max_turns = max_turns_override.unwrap_or(task.max_turns);

    let ws = match IsolatedWorkspace::create(task.id) {
        Ok(ws) => ws,
        Err(err) => {
            return TaskEvalResult {
                task_id: task.id.to_string(),
                language: task.language,
                category: task.category,
                passed: false,
                stop_reason: "workspace_error".into(),
                tool_turns: 0,
                total_tool_calls: 0,
                edit_tool_calls: 0,
                edit_tool_failures: 0,
                edit_retry_rate: 0.0,
                duration_ms: started.elapsed().as_millis() as u64,
                input_tokens: 0,
                output_tokens: 0,
                cache_read_tokens: 0,
                cache_write_tokens: 0,
                cache_hit_ratio: 0.0,
                estimated_usd_cost: 0.0,
                runtime_verified: false,
                runtime_backend: "none".into(),
                failure_reasons: vec![err],
            };
        }
    };

    if let Err(err) = seed_workspace(ws.path(), task.files) {
        return TaskEvalResult {
            task_id: task.id.to_string(),
            language: task.language,
            category: task.category,
            passed: false,
            stop_reason: "seed_error".into(),
            tool_turns: 0,
            total_tool_calls: 0,
            edit_tool_calls: 0,
            edit_tool_failures: 0,
            edit_retry_rate: 0.0,
            duration_ms: started.elapsed().as_millis() as u64,
            input_tokens: 0,
            output_tokens: 0,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
            cache_hit_ratio: 0.0,
            estimated_usd_cost: 0.0,
            runtime_verified: false,
            runtime_backend: "none".into(),
            failure_reasons: vec![err],
        };
    }

    let mut ctx = AgentRuntimeContext::new(ws.path(), ep.clone(), false, true).await;
    ctx.run_budget = Some(RunBudget {
        max_turns: Some(max_turns),
        max_tool_calls: Some(max_turns.saturating_mul(4)),
        max_elapsed_secs: Some(180),
        max_tokens: None,
    });

    let metrics = Arc::new(Mutex::new(ToolMetricsState::default()));
    let m_start = Arc::clone(&metrics);
    let m_res = Arc::clone(&metrics);

    let mut hooks = TurnHooks {
        on_tool_start: Some(Box::new(move |id: &str, name: &str, _args: &Value| {
            if let Ok(mut st) = m_start.lock() {
                st.total_tool_calls += 1;
                let edit = is_edit_tool(name);
                if edit {
                    st.edit_tool_calls += 1;
                }
                if !id.is_empty() {
                    st.call_is_edit.insert(id.to_string(), edit);
                }
            }
        })),
        on_tool_result: Some(Box::new(
            move |id: &str, name: &str, ok: bool, _output: &str| {
                if !ok {
                    if let Ok(st) = m_res.lock() {
                        let edit = st
                            .call_is_edit
                            .get(id)
                            .copied()
                            .unwrap_or_else(|| is_edit_tool(name));
                        drop(st);
                        if edit {
                            if let Ok(mut st_mut) = m_res.lock() {
                                st_mut.edit_tool_failures += 1;
                            }
                        }
                    }
                }
            },
        )),
        ..TurnHooks::default()
    };

    let mut jsonl = None;
    let loop_res = run_loop_with_ctx(
        &mut ctx,
        task.prompt,
        Some(task.id),
        max_turns,
        true,
        &mut hooks,
        &mut jsonl,
        Some(false),
    )
    .await;

    let stop_reason = ctx
        .last_stop_reason
        .as_ref()
        .map(|s| s.as_status_str().to_string())
        .unwrap_or_else(|| match &loop_res {
            Ok((_, status)) => (*status).to_string(),
            Err(_) => "error".to_string(),
        });
    let tool_turns = ctx
        .last_budget_usage
        .as_ref()
        .map(|u| u.turns)
        .unwrap_or(0);
    let usage = ctx.cumulative_usage.clone();

    ctx.shutdown().await;

    let grade = grade_workspace(ws.path(), task);
    let duration_ms = started.elapsed().as_millis() as u64;

    let mut failure_reasons = grade.failures;
    if let Err(err) = loop_res {
        failure_reasons.push(format!("agent loop error: {err}"));
    }

    let (total_tool_calls, edit_tool_calls, edit_tool_failures) = {
        let st = metrics.lock().unwrap();
        (st.total_tool_calls, st.edit_tool_calls, st.edit_tool_failures)
    };
    let edit_retry_rate = ratio(edit_tool_failures as f64, edit_tool_calls as f64);
    let cache_hit_ratio = compute_cache_hit_ratio(
        ep.kind,
        usage.prompt_tokens,
        usage.cache_read_tokens,
        usage.cache_creation_tokens,
    );
    let estimated_usd_cost = estimate_task_cost_usd(CostEstimateInput {
        provider_enum: ep.kind,
        provider_kind: provider_class,
        model: &ep.model,
        input_tokens: usage.prompt_tokens,
        output_tokens: usage.completion_tokens,
        cache_read_tokens: usage.cache_read_tokens,
        cache_write_tokens: usage.cache_creation_tokens,
        reported_cost_usd: usage.estimated_cost_usd,
    });

    TaskEvalResult {
        task_id: task.id.to_string(),
        language: task.language,
        category: task.category,
        passed: grade.passed && failure_reasons.is_empty(),
        stop_reason,
        tool_turns,
        total_tool_calls,
        edit_tool_calls,
        edit_tool_failures,
        edit_retry_rate,
        duration_ms,
        input_tokens: usage.prompt_tokens,
        output_tokens: usage.completion_tokens,
        cache_read_tokens: usage.cache_read_tokens,
        cache_write_tokens: usage.cache_creation_tokens,
        cache_hit_ratio,
        estimated_usd_cost,
        runtime_verified: grade.runtime_executed,
        runtime_backend: grade.runtime_backend,
        failure_reasons,
    }
}

/// Run a set of tasks against the endpoint configured by `config`, aggregate metrics,
/// and persist the JSON [`EvalRunReport`] to `config.report_path`.
pub async fn run_eval_suite(tasks: &[EvalTask], config: &EvalConfig) -> Result<EvalRunReport, String> {
    let ep = config.endpoint();
    let suite_started = Instant::now();
    let mut results = Vec::with_capacity(tasks.len());

    for task in tasks {
        let res = run_task_against_endpoint(
            task,
            &ep,
            config.provider_class,
            config.max_turns_override,
        )
        .await;
        results.push(res);
    }

    let total_wall_clock_ms = suite_started.elapsed().as_millis() as u64;
    let report = EvalRunReport::from_results(
        config.model.clone(),
        config.provider_enum,
        config.provider_class,
        total_wall_clock_ms,
        results,
    );
    report.write_to_path(&config.report_path)?;
    Ok(report)
}

// ---------------------------------------------------------------------------
// Deterministic local mock OpenAI-compatible SSE server for PR CI smoke runs
// ---------------------------------------------------------------------------

fn read_http_request(stream: &mut std::net::TcpStream) -> String {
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

pub fn spawn_mock_sse_server(responses: Vec<String>) -> (String, thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind local mock eval server");
    let addr = listener.local_addr().expect("mock server local_addr");
    let handle = thread::spawn(move || {
        let mut iter = responses.into_iter();
        loop {
            let Ok((mut stream, _)) = listener.accept() else {
                break;
            };
            let req = read_http_request(&mut stream);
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
                let empty = r#"{"models":[],"data":[]}"#;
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

pub fn sse_tool_call_with_usage(
    id: &str,
    name: &str,
    args: &Value,
    prompt_tokens: u64,
    completion_tokens: u64,
    cached_tokens: u64,
) -> String {
    let args_str = serde_json::to_string(args).expect("serialize tool args");
    let ev = json!({
        "choices": [{
            "delta": {
                "tool_calls": [{
                    "index": 0,
                    "id": id,
                    "type": "function",
                    "function": { "name": name, "arguments": args_str }
                }]
            },
            "finish_reason": "tool_calls"
        }],
        "usage": {
            "prompt_tokens": prompt_tokens,
            "completion_tokens": completion_tokens,
            "total_tokens": prompt_tokens + completion_tokens,
            "prompt_tokens_details": { "cached_tokens": cached_tokens }
        }
    });
    format!("data: {ev}\n\ndata: [DONE]\n\n")
}

pub fn sse_final_text_with_usage(
    text: &str,
    prompt_tokens: u64,
    completion_tokens: u64,
    cached_tokens: u64,
) -> String {
    let ev = json!({
        "choices": [{
            "delta": { "content": text },
            "finish_reason": "stop"
        }],
        "usage": {
            "prompt_tokens": prompt_tokens,
            "completion_tokens": completion_tokens,
            "total_tokens": prompt_tokens + completion_tokens,
            "prompt_tokens_details": { "cached_tokens": cached_tokens }
        }
    });
    format!("data: {ev}\n\ndata: [DONE]\n\n")
}

/// Build a scripted sequence of SSE responses that drives Champ's real agent loop
/// to inspect existing files (`read_file`), optionally trigger one controlled
/// `edit_file` failure/retry (to verify edit retry telemetry), apply the golden
/// solution via `write_file`, and return a completion summary.
pub fn build_scripted_task_responses(
    task: &EvalTask,
    simulate_edit_retry: bool,
    cached_tokens_per_turn: u64,
) -> Vec<String> {
    let mut responses = Vec::new();
    let mut seq = 0usize;

    // 1. Read every existing file that the golden patch modifies so read-before-edit guard passes.
    for patch_file in task.golden_patch {
        let already_exists = task.files.iter().any(|f| f.path == patch_file.path);
        if already_exists {
            seq += 1;
            responses.push(sse_tool_call_with_usage(
                &format!("call_read_{seq}"),
                "read_file",
                &json!({ "path": patch_file.path }),
                1_200,
                80,
                if seq > 1 { cached_tokens_per_turn } else { 0 },
            ));
        }
    }

    // 2. Optionally simulate a single failed edit_file attempt before retrying successfully.
    if simulate_edit_retry {
        if let Some(first_existing) = task
            .golden_patch
            .iter()
            .find(|p| task.files.iter().any(|f| f.path == p.path))
        {
            seq += 1;
            responses.push(sse_tool_call_with_usage(
                &format!("call_bad_edit_{seq}"),
                "edit_file",
                &json!({
                    "path": first_existing.path,
                    "old_string": "__NON_EXISTENT_ANCHOR_FOR_RETRY_METRIC__",
                    "new_string": "replacement"
                }),
                1_600,
                110,
                cached_tokens_per_turn,
            ));
        }
    }

    // 3. Apply every file in the golden patch via `write_file`.
    for patch_file in task.golden_patch {
        seq += 1;
        responses.push(sse_tool_call_with_usage(
            &format!("call_write_{seq}"),
            "write_file",
            &json!({
                "path": patch_file.path,
                "content": patch_file.content
            }),
            1_800,
            240,
            cached_tokens_per_turn,
        ));
    }

    // 4. Final summary message.
    responses.push(sse_final_text_with_usage(
        &format!("Completed task {}: updated {} file(s).", task.id, task.golden_patch.len()),
        2_000,
        90,
        cached_tokens_per_turn,
    ));

    responses
}
