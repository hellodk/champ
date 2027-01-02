//! Multi-provider LLM HTTP client with streaming SSE, retries/backoff, and timeouts.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;
use std::time::Duration;

use futures_util::StreamExt;
use reqwest::{Client, StatusCode};
use serde_json::{json, Value};

pub use super::providers::{
    detect_capabilities, list_configured_models, resolve_endpoint, resolve_endpoint_with_overrides,
    switch_endpoint_model, LlmEndpoint, ModelCapabilities, ProviderKind,
};

#[derive(Debug, Clone, Default)]
pub struct TokenUsage {
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    pub total_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_creation_tokens: u64,
}

impl TokenUsage {
    pub fn effective_prompt_tokens(&self) -> u64 {
        self.prompt_tokens
            .saturating_add(self.cache_read_tokens)
            .saturating_add(self.cache_creation_tokens)
    }
}

fn trim_trailing_api_prefix(base: &str, suffix: &str) -> String {
    let mut b = base.trim_end_matches('/').to_string();
    if b.ends_with(suffix) {
        b.truncate(b.len().saturating_sub(suffix.len()));
        b = b.trim_end_matches('/').to_string();
    }
    b
}

#[derive(Debug, Clone)]
pub struct NormalizedToolCall {
    pub id: String,
    pub name: String,
    pub arguments: String,
}

#[derive(Debug, Clone)]
pub struct LlmTurnResponse {
    pub content: String,
    pub tool_calls: Vec<NormalizedToolCall>,
    pub finish_reason: String,
    pub usage: Option<TokenUsage>,
}

impl LlmTurnResponse {
    pub fn to_assistant_message(&self) -> Value {
        if self.tool_calls.is_empty() {
            json!({
                "role": "assistant",
                "content": self.content
            })
        } else {
            let calls: Vec<Value> = self
                .tool_calls
                .iter()
                .map(|c| {
                    json!({
                        "id": c.id,
                        "type": "function",
                        "function": {
                            "name": c.name,
                            "arguments": c.arguments
                        }
                    })
                })
                .collect();
            json!({
                "role": "assistant",
                "content": if self.content.is_empty() { Value::Null } else { Value::String(self.content.clone()) },
                "tool_calls": calls
            })
        }
    }
}

const MAX_SSE_BUF_BYTES: usize = 16 * 1024 * 1024;
const DEFAULT_LLM_TIMEOUT_SECS: u64 = 600;

fn timeout_duration() -> Duration {
    let secs = std::env::var("CHAMP_LLM_TIMEOUT_SECS")
        .ok()
        .and_then(|s| s.parse::<u64>().ok())
        .filter(|&n| n > 0)
        .unwrap_or(DEFAULT_LLM_TIMEOUT_SECS);
    Duration::from_secs(secs)
}

fn connect_timeout_duration() -> Duration {
    timeout_duration().min(Duration::from_secs(30))
}

fn shared_http_client() -> Result<Client, String> {
    static SHARED: OnceLock<Client> = OnceLock::new();
    let ct = connect_timeout_duration();
    if ct == Duration::from_secs(30) {
        if let Some(c) = SHARED.get() {
            return Ok(c.clone());
        }
        let built = Client::builder()
            .connect_timeout(ct)
            .build()
            .map_err(|e| e.to_string())?;
        return Ok(SHARED.get_or_init(|| built).clone());
    }
    Client::builder()
        .connect_timeout(ct)
        .build()
        .map_err(|e| e.to_string())
}

async fn wait_for_abort(abort: Option<&AtomicBool>) {
    match abort {
        Some(flag) => loop {
            if flag.load(Ordering::SeqCst) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        },
        None => std::future::pending::<()>().await,
    }
}

async fn send_with_abort(
    req: reqwest::RequestBuilder,
    abort: Option<&AtomicBool>,
    timeout: Duration,
) -> Result<reqwest::Response, SendErr> {
    if abort.is_some_and(|a| a.load(Ordering::SeqCst)) {
        return Err(SendErr::Fatal("aborted".into()));
    }
    tokio::select! {
        biased;
        _ = wait_for_abort(abort) => Err(SendErr::Fatal("aborted".into())),
        res = tokio::time::timeout(timeout, req.send()) => match res {
            Ok(Ok(resp)) => Ok(resp),
            Ok(Err(e)) => Err(SendErr::Retryable {
                msg: e.to_string(),
                retry_after: None,
            }),
            Err(_) => Err(SendErr::Retryable {
                msg: format!(
                    "LLM request timed out after {}s (set CHAMP_LLM_TIMEOUT_SECS to increase)",
                    timeout.as_secs()
                ),
                retry_after: None,
            }),
        }
    }
}

async fn next_chunk_with_abort<S, E>(
    stream: &mut S,
    abort: Option<&AtomicBool>,
    idle_timeout: Duration,
) -> Result<Option<bytes::Bytes>, String>
where
    S: futures_util::Stream<Item = Result<bytes::Bytes, E>> + Unpin,
    E: std::fmt::Display,
{
    if abort.is_some_and(|a| a.load(Ordering::SeqCst)) {
        return Err("aborted".into());
    }
    tokio::select! {
        biased;
        _ = wait_for_abort(abort) => Err("aborted".into()),
        res = tokio::time::timeout(idle_timeout, stream.next()) => match res {
            Ok(Some(Ok(chunk))) => Ok(Some(chunk)),
            Ok(Some(Err(e))) => Err(e.to_string()),
            Ok(None) => Ok(None),
            Err(_) => Err(format!(
                "LLM stream idle timed out after {}s (set CHAMP_LLM_TIMEOUT_SECS to increase)",
                idle_timeout.as_secs()
            )),
        }
    }
}

fn format_sse_error(ev: &Value, prefix: &str) -> Option<String> {
    let err = ev.get("error").filter(|v| !v.is_null())?;
    let raw = err
        .get("message")
        .and_then(|v| v.as_str())
        .map(str::to_string)
        .unwrap_or_else(|| err.to_string());
    Some(format!(
        "{prefix}: {}",
        crate::security::scrub_secrets_in_text(&raw)
    ))
}

fn max_retries() -> u32 {
    std::env::var("CHAMP_LLM_MAX_RETRIES")
        .ok()
        .and_then(|s| s.parse::<u32>().ok())
        .unwrap_or(3)
}

fn is_retryable_status(status: StatusCode) -> bool {
    matches!(status.as_u16(), 408 | 429 | 500 | 502 | 503 | 504 | 529)
}

fn backoff_delay(attempt: u32, retry_after_header: Option<&str>) -> Duration {
    if let Some(ra) = retry_after_header.and_then(|s| s.trim().parse::<u64>().ok()) {
        return Duration::from_secs(ra.min(30));
    }
    let base_ms = 250u64.saturating_mul(1u64 << attempt.min(5));
    let jitter_ms = (std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos() as u64)
        .unwrap_or(0))
        % 150;
    Duration::from_millis((base_ms + jitter_ms).min(15_000))
}

/// Legacy JSON-value chat helper (non-streaming OpenAI shape).
pub async fn chat(ep: &LlmEndpoint, messages: &[Value], tools: &[Value]) -> Result<Value, String> {
    let resp = chat_stream(ep, messages, tools, None, None).await?;
    Ok(json!({
        "choices": [{
            "message": resp.to_assistant_message(),
            "finish_reason": resp.finish_reason
        }],
        "usage": resp.usage.as_ref().map(|u| json!({
            "prompt_tokens": u.prompt_tokens,
            "completion_tokens": u.completion_tokens,
            "total_tokens": u.total_tokens
        }))
    }))
}

/// Unified multi-provider streaming chat with retries, exponential backoff, and cancellation.
pub async fn chat_stream(
    ep: &LlmEndpoint,
    messages: &[Value],
    tools: &[Value],
    mut on_delta: Option<&mut (dyn FnMut(&str) + Send)>,
    abort: Option<&AtomicBool>,
) -> Result<LlmTurnResponse, String> {
    let client = shared_http_client()?;
    let retries = max_retries();
    let mut attempt = 0u32;

    loop {
        if abort.is_some_and(|a| a.load(Ordering::SeqCst)) {
            return Err("aborted".into());
        }
        let cb = on_delta
            .as_mut()
            .map(|f| &mut **f as &mut (dyn FnMut(&str) + Send));
        let outcome = match ep.kind {
            ProviderKind::Anthropic => {
                send_anthropic(&client, ep, messages, tools, cb, abort).await
            }
            ProviderKind::Gemini => send_gemini(&client, ep, messages, tools, cb, abort).await,
            _ => send_openai(&client, ep, messages, tools, cb, abort).await,
        };
        match outcome {
            Ok(resp) => return Ok(resp),
            Err(SendErr::Retryable { msg, retry_after }) if attempt < retries => {
                let wait = backoff_delay(attempt, retry_after.as_deref());
                attempt += 1;
                let mut slept = Duration::ZERO;
                while slept < wait {
                    if abort.is_some_and(|a| a.load(Ordering::SeqCst)) {
                        return Err("aborted".into());
                    }
                    let step = Duration::from_millis(50).min(wait - slept);
                    tokio::time::sleep(step).await;
                    slept += step;
                }
                let _ = msg;
            }
            Err(SendErr::Retryable { msg, .. }) | Err(SendErr::Fatal(msg)) => return Err(msg),
        }
    }
}

enum SendErr {
    Retryable {
        msg: String,
        retry_after: Option<String>,
    },
    Fatal(String),
}

fn thinking_disabled_by_env() -> bool {
    std::env::var("CHAMP_NO_THINK")
        .ok()
        .map(|s| s.trim().to_ascii_lowercase())
        .is_some_and(|v| matches!(v.as_str(), "1" | "true" | "yes"))
}

pub fn render_xml_tools_prompt(tools: &[Value]) -> String {
    let mut out = String::from(
        "You can call tools by emitting one or more XML blocks with valid JSON arguments:\n\
         <tool_call><name>TOOL_NAME</name><arguments>{\"key\":\"value\"}</arguments></tool_call>\n\n\
         Available tools:\n",
    );
    for t in tools {
        let func = t.get("function").unwrap_or(t);
        let name = func.get("name").and_then(|v| v.as_str()).unwrap_or("");
        if name.is_empty() {
            continue;
        }
        let desc = func
            .get("description")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let params = func
            .get("parameters")
            .map(|v| v.to_string())
            .unwrap_or_else(|| "{}".into());
        out.push_str(&format!("- `{name}`: {desc} | params: {params}\n"));
    }
    out
}

pub fn parse_xml_tool_calls(text: &str) -> (String, Vec<NormalizedToolCall>) {
    let mut calls = Vec::new();
    let mut remaining = String::with_capacity(text.len());
    let mut rest = text;
    let mut idx = 0usize;

    while let Some(start) = rest.find("<tool_call>") {
        remaining.push_str(&rest[..start]);
        let after_start = &rest[start + "<tool_call>".len()..];
        let Some(end) = after_start.find("</tool_call>") else {
            remaining.push_str(&rest[start..]);
            rest = "";
            break;
        };
        let block = &after_start[..end];
        let name = extract_xml_tag(block, "name").map(str::trim);
        let args = extract_xml_tag(block, "arguments")
            .map(str::trim)
            .unwrap_or("{}");
        if let Some(name) = name.filter(|n| !n.is_empty()) {
            if serde_json::from_str::<Value>(args).is_ok() {
                calls.push(NormalizedToolCall {
                    id: format!("xml_call_{idx}"),
                    name: name.to_string(),
                    arguments: args.to_string(),
                });
                idx += 1;
            } else {
                remaining.push_str(&rest[start..start + "<tool_call>".len() + end + "</tool_call>".len()]);
            }
        } else {
            remaining.push_str(&rest[start..start + "<tool_call>".len() + end + "</tool_call>".len()]);
        }
        rest = &after_start[end + "</tool_call>".len()..];
    }
    remaining.push_str(rest);
    (remaining.trim().to_string(), calls)
}

fn extract_xml_tag<'a>(block: &'a str, tag: &str) -> Option<&'a str> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let start = block.find(&open)? + open.len();
    let end = block[start..].find(&close)? + start;
    Some(&block[start..end])
}

fn flatten_tool_history_for_text_model(messages: Vec<Value>) -> Vec<Value> {
    let mut out: Vec<Value> = Vec::with_capacity(messages.len());
    for msg in messages {
        let role = msg.get("role").and_then(|v| v.as_str()).unwrap_or("");
        let (norm_role, text) = match role {
            "assistant" if msg.get("tool_calls").and_then(|v| v.as_array()).is_some() => {
                let mut parts = Vec::new();
                if let Some(c) = msg.get("content").and_then(|v| v.as_str()) {
                    if !c.trim().is_empty() {
                        parts.push(c.to_string());
                    }
                }
                if let Some(tcs) = msg.get("tool_calls").and_then(|v| v.as_array()) {
                    for tc in tcs {
                        let func = tc.get("function").unwrap_or(&Value::Null);
                        let name = func.get("name").and_then(|v| v.as_str()).unwrap_or("tool");
                        let args = func
                            .get("arguments")
                            .and_then(|v| v.as_str())
                            .unwrap_or("{}");
                        parts.push(format!("<tool_call><name>{name}</name><arguments>{args}</arguments></tool_call>"));
                    }
                }
                ("assistant", parts.join("\n"))
            }
            "tool" => {
                let call_id = msg
                    .get("tool_call_id")
                    .and_then(|v| v.as_str())
                    .unwrap_or("tool");
                let content = msg.get("content").and_then(|v| v.as_str()).unwrap_or("");
                ("user", format!("[Tool result ({call_id})]\n{content}"))
            }
            "user" | "assistant" => {
                let content = msg.get("content").and_then(|v| v.as_str()).unwrap_or("");
                (role, content.to_string())
            }
            _ => {
                out.push(msg);
                continue;
            }
        };

        if let Some(last) = out.last_mut() {
            if last.get("role").and_then(|v| v.as_str()) == Some(norm_role) {
                if let Some(prev) = last.get("content").and_then(|v| v.as_str()) {
                    let merged = if prev.is_empty() {
                        text
                    } else if text.is_empty() {
                        prev.to_string()
                    } else {
                        format!("{prev}\n\n{text}")
                    };
                    last["content"] = Value::String(merged);
                    continue;
                }
            }
        }
        out.push(json!({ "role": norm_role, "content": text }));
    }
    out
}

pub fn build_openai_request(
    ep: &LlmEndpoint,
    messages: &[Value],
    tools: &[Value],
    stream: bool,
) -> Value {
    let (mut normalized_messages, _) = super::recovery::normalize_transcript_messages(messages);
    if !ep.capabilities.supports_tools {
        normalized_messages = flatten_tool_history_for_text_model(normalized_messages);
        if !tools.is_empty() {
            let xml_prompt = render_xml_tools_prompt(tools);
            if normalized_messages
                .first()
                .and_then(|m| m.get("role"))
                .and_then(|r| r.as_str())
                == Some("system")
            {
                let existing = normalized_messages[0]
                    .get("content")
                    .and_then(|c| c.as_str())
                    .unwrap_or("")
                    .trim();
                let merged = if existing.is_empty() {
                    xml_prompt
                } else {
                    format!("{xml_prompt}\n\n{existing}")
                };
                normalized_messages[0]["content"] = Value::String(merged);
            } else {
                normalized_messages.insert(
                    0,
                    json!({
                        "role": "system",
                        "content": xml_prompt
                    }),
                );
            }
        }
    }
    let mut payload = json!({
        "model": ep.model,
        "messages": normalized_messages,
        "stream": stream
    });
    if stream {
        payload["stream_options"] = json!({ "include_usage": true });
    }
    if ep.capabilities.supports_tools && !tools.is_empty() {
        payload["tools"] = Value::Array(tools.to_vec());
    }
    if thinking_disabled_by_env() {
        match ep.kind {
            ProviderKind::Ollama => {
                payload["think"] = json!(false);
            }
            ProviderKind::OpenAiCompatible | ProviderKind::Vllm | ProviderKind::LlamaCpp => {
                payload["chat_template_kwargs"] = json!({ "enable_thinking": false });
            }
            _ => {}
        }
    }
    payload
}

fn should_fallback_to_xml_tools(status: StatusCode, body: &str) -> bool {
    if !matches!(
        status,
        StatusCode::BAD_REQUEST
            | StatusCode::UNPROCESSABLE_ENTITY
            | StatusCode::INTERNAL_SERVER_ERROR
            | StatusCode::NOT_IMPLEMENTED
    ) {
        return false;
    }
    let lower = body.to_ascii_lowercase();
    lower.contains("failed to parse tool call arguments as json")
        || lower.contains("failed to parse tool call")
        || lower.contains("does not support tools")
        || lower.contains("tools is not supported")
        || lower.contains("tool_calls is not supported")
        || lower.contains("tool calling is not supported")
        || lower.contains("function calling is not supported")
        || lower.contains("unrecognized request argument supplied: tools")
        || lower.contains("unknown field `tools`")
        || lower.contains("unknown field \"tools\"")
        || lower.contains("invalid tool call")
        || (lower.contains("tool") && lower.contains("not supported"))
}

async fn send_openai(
    client: &Client,
    ep: &LlmEndpoint,
    messages: &[Value],
    tools: &[Value],
    on_delta: Option<&mut (dyn FnMut(&str) + Send)>,
    abort: Option<&AtomicBool>,
) -> Result<LlmTurnResponse, SendErr> {
    let mut fallback_ep = ep.clone();
    let mut active_ep = ep;
    let mut used_xml_fallback = false;

    loop {
        let trimmed_base = active_ep.base_url.trim_end_matches('/');
        let url = if trimmed_base.ends_with("/v1") {
            format!("{trimmed_base}/chat/completions")
        } else {
            format!("{trimmed_base}/v1/chat/completions")
        };
        let stream = active_ep.capabilities.supports_streaming;
        let payload = build_openai_request(active_ep, messages, tools, stream);
        let mut req = client.post(&url).json(&payload);
        if let Some(key) = &active_ep.api_key {
            if !key.is_empty() {
                req = req.bearer_auth(key);
            }
        }
        let resp = send_with_abort(req, abort, timeout_duration()).await?;
        let status = resp.status();
        if !status.is_success() {
            let retry_after = resp
                .headers()
                .get("retry-after")
                .and_then(|v| v.to_str().ok())
                .map(|s| s.to_string());
            let body = tokio::time::timeout(timeout_duration(), resp.text())
                .await
                .ok()
                .and_then(|r| r.ok())
                .unwrap_or_default();
            if !used_xml_fallback
                && active_ep.capabilities.supports_tools
                && !tools.is_empty()
                && should_fallback_to_xml_tools(status, &body)
            {
                fallback_ep.capabilities.supports_tools = false;
                active_ep = &fallback_ep;
                used_xml_fallback = true;
                continue;
            }
            let msg = format!(
                "LLM HTTP {status}: {}",
                crate::security::scrub_secrets_in_text(&body)
            );
            return if is_retryable_status(status) {
                Err(SendErr::Retryable { msg, retry_after })
            } else {
                Err(SendErr::Fatal(msg))
            };
        }

        let content_type = resp
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_ascii_lowercase();

        if !stream || content_type.contains("application/json") {
            let body: Value = tokio::select! {
                biased;
                _ = wait_for_abort(abort) => return Err(SendErr::Fatal("aborted".into())),
                res = tokio::time::timeout(timeout_duration(), resp.json()) => match res {
                    Ok(Ok(v)) => v,
                    Ok(Err(e)) => return Err(SendErr::Fatal(e.to_string())),
                    Err(_) => return Err(SendErr::Fatal("LLM response body timed out".into())),
                }
            };
            let mut turn = parse_openai_json(&body, on_delta).map_err(SendErr::Fatal)?;
            if !active_ep.capabilities.supports_tools && !tools.is_empty() && turn.tool_calls.is_empty()
            {
                let (clean, parsed) = parse_xml_tool_calls(&turn.content);
                if !parsed.is_empty() {
                    turn.content = clean;
                    turn.tool_calls = parsed;
                }
            }
            return Ok(turn);
        }

        let mut turn = parse_openai_sse(resp, on_delta, abort)
            .await
            .map_err(SendErr::Fatal)?;
        if !active_ep.capabilities.supports_tools && !tools.is_empty() && turn.tool_calls.is_empty()
        {
            let (clean, parsed) = parse_xml_tool_calls(&turn.content);
            if !parsed.is_empty() {
                turn.content = clean;
                turn.tool_calls = parsed;
            }
        }
        return Ok(turn);
    }
}

pub fn parse_openai_json(
    body: &Value,
    mut on_delta: Option<&mut (dyn FnMut(&str) + Send)>,
) -> Result<LlmTurnResponse, String> {
    let choice = body
        .get("choices")
        .and_then(|c| c.as_array())
        .and_then(|a| a.first())
        .ok_or_else(|| "LLM returned no choices".to_string())?;
    let finish_reason = choice
        .get("finish_reason")
        .and_then(|v| v.as_str())
        .unwrap_or("stop")
        .to_string();
    let msg = choice.get("message").cloned().unwrap_or(json!({}));
    let content = msg
        .get("content")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    if !content.is_empty() {
        if let Some(cb) = on_delta.as_mut() {
            cb(&content);
        }
    }
    let tool_calls = msg
        .get("tool_calls")
        .and_then(|t| t.as_array())
        .map(|arr| {
            arr.iter()
                .enumerate()
                .map(|(idx, tc)| {
                    let id = tc
                        .get("id")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string())
                        .unwrap_or_else(|| format!("call_{idx}"));
                    let func = tc.get("function").unwrap_or(&Value::Null);
                    let name = func
                        .get("name")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    let arguments = func
                        .get("arguments")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string())
                        .unwrap_or_else(|| {
                            func.get("arguments")
                                .map(|v| v.to_string())
                                .unwrap_or_else(|| "{}".into())
                        });
                    NormalizedToolCall {
                        id,
                        name,
                        arguments,
                    }
                })
                .collect()
        })
        .unwrap_or_default();
    let usage = body.get("usage").map(|u| {
        let prompt_tokens = u.get("prompt_tokens").and_then(|v| v.as_u64()).unwrap_or(0);
        let completion_tokens = u
            .get("completion_tokens")
            .and_then(|v| v.as_u64())
            .unwrap_or(0);
        let raw_total = u.get("total_tokens").and_then(|v| v.as_u64()).unwrap_or(0);
        let cache_read_tokens = u
            .pointer("/prompt_tokens_details/cached_tokens")
            .and_then(|v| v.as_u64())
            .unwrap_or(0);
        TokenUsage {
            prompt_tokens,
            completion_tokens,
            total_tokens: if raw_total > 0 {
                raw_total
            } else {
                prompt_tokens + completion_tokens
            },
            cache_read_tokens,
            cache_creation_tokens: 0,
        }
    });
    Ok(LlmTurnResponse {
        content,
        tool_calls,
        finish_reason,
        usage,
    })
}

#[derive(Default)]
struct PartialToolCall {
    id: String,
    name: String,
    arguments: String,
}

fn handle_openai_sse_line(
    line: &str,
    content: &mut String,
    finish_reason: &mut String,
    calls: &mut BTreeMap<usize, PartialToolCall>,
    usage: &mut Option<TokenUsage>,
    on_delta: &mut Option<&mut (dyn FnMut(&str) + Send)>,
) -> Result<bool, String> {
    let trimmed = line.trim();
    if trimmed.is_empty() || trimmed.starts_with(':') {
        return Ok(false);
    }
    let Some(data) = trimmed.strip_prefix("data:") else {
        return Ok(false);
    };
    let data = data.trim();
    if data == "[DONE]" {
        return Ok(true);
    }
    let Ok(ev) = serde_json::from_str::<Value>(data) else {
        return Ok(false);
    };
    if let Some(err_msg) = format_sse_error(&ev, "LLM stream error") {
        return Err(err_msg);
    }
    if let Some(u) = ev.get("usage").filter(|v| v.is_object()) {
        let prompt_tokens = u.get("prompt_tokens").and_then(|v| v.as_u64()).unwrap_or(0);
        let completion_tokens = u
            .get("completion_tokens")
            .and_then(|v| v.as_u64())
            .unwrap_or(0);
        let raw_total = u.get("total_tokens").and_then(|v| v.as_u64()).unwrap_or(0);
        let cache_read_tokens = u
            .pointer("/prompt_tokens_details/cached_tokens")
            .and_then(|v| v.as_u64())
            .unwrap_or(0);
        *usage = Some(TokenUsage {
            prompt_tokens,
            completion_tokens,
            total_tokens: if raw_total > 0 {
                raw_total
            } else {
                prompt_tokens + completion_tokens
            },
            cache_read_tokens,
            cache_creation_tokens: 0,
        });
    }
    let Some(choice) = ev
        .get("choices")
        .and_then(|c| c.as_array())
        .and_then(|a| a.first())
    else {
        return Ok(false);
    };
    if let Some(fr) = choice.get("finish_reason").and_then(|v| v.as_str()) {
        *finish_reason = fr.to_string();
    }
    let Some(delta) = choice.get("delta") else {
        return Ok(false);
    };
    if let Some(reasoning) = delta
        .get("reasoning_content")
        .or_else(|| delta.get("reasoning"))
        .and_then(|v| v.as_str())
    {
        if !reasoning.is_empty() {
            if let Some(cb) = on_delta.as_mut() {
                cb(&format!("<think>{reasoning}</think>"));
            }
        }
    }
    if let Some(text) = delta.get("content").and_then(|v| v.as_str()) {
        if !text.is_empty() {
            content.push_str(text);
            if let Some(cb) = on_delta.as_mut() {
                cb(text);
            }
        }
    }
    if let Some(tc_arr) = delta.get("tool_calls").and_then(|v| v.as_array()) {
        for (slot, tc) in tc_arr.iter().enumerate() {
            let id_opt = tc
                .get("id")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty());
            let idx = if let Some(explicit_idx) = tc.get("index").and_then(|v| v.as_u64()) {
                explicit_idx as usize
            } else if let Some(id) = id_opt {
                calls
                    .iter()
                    .find(|(_, c)| c.id == id)
                    .map(|(&k, _)| k)
                    .unwrap_or_else(|| {
                        let mut candidate = slot;
                        while calls.contains_key(&candidate) {
                            candidate += 1;
                        }
                        candidate
                    })
            } else {
                slot
            };
            let entry = calls.entry(idx).or_default();
            if let Some(id) = id_opt {
                entry.id = id.to_string();
            }
            if let Some(func) = tc.get("function") {
                if let Some(name) = func.get("name").and_then(|v| v.as_str()) {
                    entry.name.push_str(name);
                }
                if let Some(args) = func.get("arguments").and_then(|v| v.as_str()) {
                    entry.arguments.push_str(args);
                }
            }
        }
    }
    Ok(false)
}

async fn parse_openai_sse(
    resp: reqwest::Response,
    mut on_delta: Option<&mut (dyn FnMut(&str) + Send)>,
    abort: Option<&AtomicBool>,
) -> Result<LlmTurnResponse, String> {
    let mut stream = resp.bytes_stream();
    let idle_timeout = timeout_duration();
    let mut raw_buf: Vec<u8> = Vec::new();
    let mut content = String::new();
    let mut finish_reason = "stop".to_string();
    let mut calls: BTreeMap<usize, PartialToolCall> = BTreeMap::new();
    let mut usage: Option<TokenUsage> = None;
    let mut done = false;

    while let Some(chunk) = next_chunk_with_abort(&mut stream, abort, idle_timeout).await? {
        if raw_buf.len() + chunk.len() > MAX_SSE_BUF_BYTES {
            return Err("LLM SSE line buffer exceeded 16 MiB".into());
        }
        raw_buf.extend_from_slice(&chunk);
        while let Some(pos) = raw_buf.iter().position(|&b| b == b'\n') {
            let line_bytes: Vec<u8> = raw_buf.drain(..=pos).collect();
            let line = String::from_utf8_lossy(&line_bytes);
            if handle_openai_sse_line(
                &line,
                &mut content,
                &mut finish_reason,
                &mut calls,
                &mut usage,
                &mut on_delta,
            )? {
                done = true;
                break;
            }
        }
        if done {
            break;
        }
    }
    if !done && !raw_buf.is_empty() {
        let trailing = String::from_utf8_lossy(&raw_buf);
        let _ = handle_openai_sse_line(
            &trailing,
            &mut content,
            &mut finish_reason,
            &mut calls,
            &mut usage,
            &mut on_delta,
        )?;
    }

    let tool_calls = calls
        .into_iter()
        .map(|(idx, c)| NormalizedToolCall {
            id: if c.id.is_empty() {
                format!("call_{idx}")
            } else {
                c.id
            },
            name: c.name,
            arguments: if c.arguments.is_empty() {
                "{}".into()
            } else {
                c.arguments
            },
        })
        .collect();

    Ok(LlmTurnResponse {
        content,
        tool_calls,
        finish_reason,
        usage,
    })
}

/// Convert OpenAI-normalized conversation messages and tools into Anthropic `/v1/messages` body.
fn sanitize_anthropic_tool_id(raw: &str, id_map: &mut BTreeMap<String, String>) -> String {
    if !raw.is_empty()
        && raw
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        return raw.to_string();
    }
    if let Some(existing) = id_map.get(raw) {
        return existing.clone();
    }
    let cleaned: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .take(40)
        .collect();
    let idx = id_map.len() + 1;
    let mapped = if cleaned.is_empty() {
        format!("toolu_{idx}")
    } else {
        format!("toolu_{idx}_{cleaned}")
    };
    id_map.insert(raw.to_string(), mapped.clone());
    mapped
}

pub fn build_anthropic_request(
    ep: &LlmEndpoint,
    messages: &[Value],
    tools: &[Value],
    stream: bool,
) -> Value {
    let (normalized_messages, _) = super::recovery::normalize_transcript_messages(messages);
    let mut system_parts = Vec::new();
    let mut out_msgs: Vec<Value> = Vec::new();
    let mut tool_id_map: BTreeMap<String, String> = BTreeMap::new();

    for m in &normalized_messages {
        let role = m.get("role").and_then(|v| v.as_str()).unwrap_or("");
        match role {
            "system" => {
                if let Some(s) = m.get("content").and_then(|v| v.as_str()) {
                    if !s.is_empty() {
                        system_parts.push(s.to_string());
                    }
                }
            }
            "user" => {
                let text = m.get("content").and_then(|v| v.as_str()).unwrap_or("");
                // Coalesce consecutive user turns (including text notices following tool_result
                // blocks) so Anthropic always receives strict user/assistant alternation.
                if let Some(last) = out_msgs.last_mut() {
                    if last.get("role").and_then(|v| v.as_str()) == Some("user") {
                        if let Some(arr) = last.get_mut("content").and_then(|v| v.as_array_mut()) {
                            arr.push(json!({ "type": "text", "text": text }));
                            continue;
                        }
                        if let Some(prev) = last.get("content").and_then(|v| v.as_str()) {
                            let merged = if prev.is_empty() {
                                text.to_string()
                            } else if text.is_empty() {
                                prev.to_string()
                            } else {
                                format!("{prev}\n\n{text}")
                            };
                            last["content"] = Value::String(merged);
                            continue;
                        }
                    }
                }
                out_msgs.push(json!({ "role": "user", "content": text }));
            }
            "assistant" => {
                let mut blocks = Vec::new();
                if let Some(text) = m.get("content").and_then(|v| v.as_str()) {
                    if !text.is_empty() {
                        blocks.push(json!({ "type": "text", "text": text }));
                    }
                }
                if let Some(tcs) = m.get("tool_calls").and_then(|v| v.as_array()) {
                    for tc in tcs {
                        let raw_id = tc.get("id").and_then(|v| v.as_str()).unwrap_or("call");
                        let id = sanitize_anthropic_tool_id(raw_id, &mut tool_id_map);
                        let func = tc.get("function").unwrap_or(&Value::Null);
                        let name = func.get("name").and_then(|v| v.as_str()).unwrap_or("");
                        let args_raw = func
                            .get("arguments")
                            .and_then(|v| v.as_str())
                            .unwrap_or("{}");
                        let input: Value = serde_json::from_str(args_raw).unwrap_or(json!({}));
                        blocks.push(json!({
                            "type": "tool_use",
                            "id": id,
                            "name": name,
                            "input": input
                        }));
                    }
                }
                if blocks.is_empty() {
                    continue;
                }
                if let Some(last) = out_msgs.last_mut() {
                    if last.get("role").and_then(|v| v.as_str()) == Some("assistant") {
                        if let Some(arr) = last.get_mut("content").and_then(|v| v.as_array_mut()) {
                            arr.extend(blocks);
                            continue;
                        }
                    }
                }
                out_msgs.push(json!({ "role": "assistant", "content": blocks }));
            }
            "tool" => {
                let raw_id = m
                    .get("tool_call_id")
                    .and_then(|v| v.as_str())
                    .unwrap_or("call");
                let id = sanitize_anthropic_tool_id(raw_id, &mut tool_id_map);
                let text = m.get("content").and_then(|v| v.as_str()).unwrap_or("");
                let block = json!({
                    "type": "tool_result",
                    "tool_use_id": id,
                    "content": text
                });
                // Merge adjacent tool results into a single user turn as Anthropic requires.
                if let Some(last) = out_msgs.last_mut() {
                    if last.get("role").and_then(|v| v.as_str()) == Some("user") {
                        if let Some(arr) = last.get_mut("content").and_then(|v| v.as_array_mut()) {
                            arr.push(block);
                            continue;
                        }
                        if let Some(prev_text) = last.get("content").and_then(|v| v.as_str()) {
                            last["content"] = json!([
                                { "type": "text", "text": prev_text },
                                block
                            ]);
                            continue;
                        }
                    }
                }
                out_msgs.push(json!({ "role": "user", "content": [block] }));
            }
            _ => {}
        }
    }

    let mut anth_tools: Vec<Value> = tools
        .iter()
        .filter_map(|t| {
            let f = t.get("function")?;
            Some(json!({
                "name": f.get("name")?,
                "description": f.get("description").and_then(|v| v.as_str()).unwrap_or(""),
                "input_schema": f.get("parameters").cloned().unwrap_or_else(|| json!({"type": "object", "properties": {}}))
            }))
        })
        .collect();
    if let Some(last) = anth_tools.last_mut().and_then(|v| v.as_object_mut()) {
        last.insert("cache_control".into(), json!({ "type": "ephemeral" }));
    }

    let mut body = json!({
        "model": ep.model,
        "max_tokens": ep.capabilities.max_output_tokens,
        "messages": out_msgs,
        "stream": stream
    });
    if !system_parts.is_empty() {
        body["system"] = json!([{
            "type": "text",
            "text": system_parts.join("\n\n"),
            "cache_control": { "type": "ephemeral" }
        }]);
    }
    if ep.capabilities.supports_tools && !anth_tools.is_empty() {
        body["tools"] = Value::Array(anth_tools);
    }
    body
}

async fn send_anthropic(
    client: &Client,
    ep: &LlmEndpoint,
    messages: &[Value],
    tools: &[Value],
    on_delta: Option<&mut (dyn FnMut(&str) + Send)>,
    abort: Option<&AtomicBool>,
) -> Result<LlmTurnResponse, SendErr> {
    let root = trim_trailing_api_prefix(&ep.base_url, "/v1");
    let url = format!("{root}/v1/messages");
    let stream = ep.capabilities.supports_streaming;
    let payload = build_anthropic_request(ep, messages, tools, stream);
    let mut req = client
        .post(&url)
        .header("anthropic-version", "2023-06-01")
        .json(&payload);
    if let Some(key) = &ep.api_key {
        if !key.is_empty() {
            req = req.header("x-api-key", key);
        }
    }
    let resp = send_with_abort(req, abort, timeout_duration()).await?;
    let status = resp.status();
    if !status.is_success() {
        let retry_after = resp
            .headers()
            .get("retry-after")
            .and_then(|v| v.to_str().ok())
            .map(|s| s.to_string());
        let body = tokio::time::timeout(timeout_duration(), resp.text())
            .await
            .ok()
            .and_then(|r| r.ok())
            .unwrap_or_default();
        let msg = format!(
            "Anthropic HTTP {status}: {}",
            crate::security::scrub_secrets_in_text(&body)
        );
        return if is_retryable_status(status) {
            Err(SendErr::Retryable { msg, retry_after })
        } else {
            Err(SendErr::Fatal(msg))
        };
    }

    let content_type = resp
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();
    if !stream || content_type.contains("application/json") {
        let body: Value = tokio::select! {
            biased;
            _ = wait_for_abort(abort) => return Err(SendErr::Fatal("aborted".into())),
            res = tokio::time::timeout(timeout_duration(), resp.json()) => match res {
                Ok(Ok(v)) => v,
                Ok(Err(e)) => return Err(SendErr::Fatal(e.to_string())),
                Err(_) => return Err(SendErr::Fatal("Anthropic response body timed out".into())),
            }
        };
        return parse_anthropic_json(&body, on_delta).map_err(SendErr::Fatal);
    }
    parse_anthropic_sse(resp, on_delta, abort)
        .await
        .map_err(SendErr::Fatal)
}

pub fn parse_anthropic_json(
    body: &Value,
    mut on_delta: Option<&mut (dyn FnMut(&str) + Send)>,
) -> Result<LlmTurnResponse, String> {
    let mut content = String::new();
    let mut tool_calls = Vec::new();
    if let Some(blocks) = body.get("content").and_then(|v| v.as_array()) {
        for b in blocks {
            match b.get("type").and_then(|v| v.as_str()).unwrap_or("") {
                "text" => {
                    if let Some(t) = b.get("text").and_then(|v| v.as_str()) {
                        content.push_str(t);
                    }
                }
                "tool_use" => {
                    let id = b
                        .get("id")
                        .and_then(|v| v.as_str())
                        .unwrap_or("call")
                        .to_string();
                    let name = b
                        .get("name")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    let input = b.get("input").cloned().unwrap_or(json!({}));
                    tool_calls.push(NormalizedToolCall {
                        id,
                        name,
                        arguments: input.to_string(),
                    });
                }
                _ => {}
            }
        }
    }
    if !content.is_empty() {
        if let Some(cb) = on_delta.as_mut() {
            cb(&content);
        }
    }
    let finish_reason = body
        .get("stop_reason")
        .and_then(|v| v.as_str())
        .unwrap_or("stop")
        .to_string();
    let usage = body.get("usage").map(|u| {
        let pt = u.get("input_tokens").and_then(|v| v.as_u64()).unwrap_or(0);
        let ct = u.get("output_tokens").and_then(|v| v.as_u64()).unwrap_or(0);
        TokenUsage {
            prompt_tokens: pt,
            completion_tokens: ct,
            total_tokens: pt + ct,
            cache_read_tokens: u
                .get("cache_read_input_tokens")
                .and_then(|v| v.as_u64())
                .unwrap_or(0),
            cache_creation_tokens: u
                .get("cache_creation_input_tokens")
                .and_then(|v| v.as_u64())
                .unwrap_or(0),
        }
    });
    Ok(LlmTurnResponse {
        content,
        tool_calls,
        finish_reason,
        usage,
    })
}

fn handle_anthropic_sse_line(
    line: &str,
    content: &mut String,
    finish_reason: &mut String,
    calls: &mut BTreeMap<usize, PartialToolCall>,
    input_tokens: &mut u64,
    output_tokens: &mut u64,
    on_delta: &mut Option<&mut (dyn FnMut(&str) + Send)>,
) -> Result<(), String> {
    let Some(data) = line.trim().strip_prefix("data:") else {
        return Ok(());
    };
    let Ok(ev) = serde_json::from_str::<Value>(data.trim()) else {
        return Ok(());
    };
    if ev.get("type").and_then(|v| v.as_str()) == Some("error")
        || ev.get("error").is_some_and(|v| !v.is_null())
    {
        if let Some(msg) = format_sse_error(&ev, "Anthropic stream error") {
            return Err(msg);
        }
        return Err(format!(
            "Anthropic stream error: {}",
            crate::security::scrub_secrets_in_text(&ev.to_string())
        ));
    }
    match ev.get("type").and_then(|v| v.as_str()).unwrap_or("") {
        "message_start" => {
            if let Some(pt) = ev
                .get("message")
                .and_then(|m| m.get("usage"))
                .and_then(|u| u.get("input_tokens"))
                .and_then(|v| v.as_u64())
            {
                *input_tokens = pt;
            }
        }
        "content_block_start" => {
            let idx = ev.get("index").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
            if let Some(cb) = ev.get("content_block") {
                if cb.get("type").and_then(|v| v.as_str()) == Some("tool_use") {
                    let entry = calls.entry(idx).or_default();
                    entry.id = cb
                        .get("id")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    entry.name = cb
                        .get("name")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                }
            }
        }
        "content_block_delta" => {
            let idx = ev.get("index").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
            if let Some(delta) = ev.get("delta") {
                match delta.get("type").and_then(|v| v.as_str()).unwrap_or("") {
                    "text_delta" => {
                        if let Some(t) = delta.get("text").and_then(|v| v.as_str()) {
                            content.push_str(t);
                            if let Some(cb) = on_delta.as_mut() {
                                cb(t);
                            }
                        }
                    }
                    "input_json_delta" => {
                        if let Some(p) = delta.get("partial_json").and_then(|v| v.as_str()) {
                            calls.entry(idx).or_default().arguments.push_str(p);
                        }
                    }
                    _ => {}
                }
            }
        }
        "message_delta" => {
            if let Some(sr) = ev
                .get("delta")
                .and_then(|d| d.get("stop_reason"))
                .and_then(|v| v.as_str())
            {
                *finish_reason = sr.to_string();
            }
            if let Some(ot) = ev
                .get("usage")
                .and_then(|u| u.get("output_tokens"))
                .and_then(|v| v.as_u64())
            {
                *output_tokens = ot;
            }
        }
        _ => {}
    }
    Ok(())
}

async fn parse_anthropic_sse(
    resp: reqwest::Response,
    mut on_delta: Option<&mut (dyn FnMut(&str) + Send)>,
    abort: Option<&AtomicBool>,
) -> Result<LlmTurnResponse, String> {
    let mut stream = resp.bytes_stream();
    let idle_timeout = timeout_duration();
    let mut raw_buf: Vec<u8> = Vec::new();
    let mut content = String::new();
    let mut finish_reason = "stop".to_string();
    let mut calls: BTreeMap<usize, PartialToolCall> = BTreeMap::new();
    let mut input_tokens = 0u64;
    let mut output_tokens = 0u64;

    while let Some(chunk) = next_chunk_with_abort(&mut stream, abort, idle_timeout).await? {
        if raw_buf.len() + chunk.len() > MAX_SSE_BUF_BYTES {
            return Err("Anthropic SSE line buffer exceeded 16 MiB".into());
        }
        raw_buf.extend_from_slice(&chunk);
        while let Some(pos) = raw_buf.iter().position(|&b| b == b'\n') {
            let line_bytes: Vec<u8> = raw_buf.drain(..=pos).collect();
            let line = String::from_utf8_lossy(&line_bytes);
            handle_anthropic_sse_line(
                &line,
                &mut content,
                &mut finish_reason,
                &mut calls,
                &mut input_tokens,
                &mut output_tokens,
                &mut on_delta,
            )?;
        }
    }
    if !raw_buf.is_empty() {
        let trailing = String::from_utf8_lossy(&raw_buf);
        handle_anthropic_sse_line(
            &trailing,
            &mut content,
            &mut finish_reason,
            &mut calls,
            &mut input_tokens,
            &mut output_tokens,
            &mut on_delta,
        )?;
    }

    let tool_calls = calls
        .into_iter()
        .map(|(idx, c)| NormalizedToolCall {
            id: if c.id.is_empty() {
                format!("call_{idx}")
            } else {
                c.id
            },
            name: c.name,
            arguments: if c.arguments.is_empty() {
                "{}".into()
            } else {
                c.arguments
            },
        })
        .collect();

    Ok(LlmTurnResponse {
        content,
        tool_calls,
        finish_reason,
        usage: Some(TokenUsage {
            prompt_tokens: input_tokens,
            completion_tokens: output_tokens,
            total_tokens: input_tokens + output_tokens,
            cache_read_tokens: 0,
            cache_creation_tokens: 0,
        }),
    })
}

pub fn build_gemini_request(ep: &LlmEndpoint, messages: &[Value], tools: &[Value]) -> Value {
    let (normalized_messages, _) = super::recovery::normalize_transcript_messages(messages);
    let mut system_parts = Vec::new();
    let mut contents: Vec<Value> = Vec::new();
    let mut call_names: BTreeMap<String, String> = BTreeMap::new();

    for m in &normalized_messages {
        let role = m.get("role").and_then(|v| v.as_str()).unwrap_or("");
        match role {
            "system" => {
                if let Some(s) = m.get("content").and_then(|v| v.as_str()) {
                    if !s.is_empty() {
                        system_parts.push(json!({ "text": s }));
                    }
                }
            }
            "user" => {
                let text = m.get("content").and_then(|v| v.as_str()).unwrap_or("");
                if let Some(last) = contents.last_mut() {
                    if last.get("role").and_then(|v| v.as_str()) == Some("user") {
                        if let Some(parts) = last.get_mut("parts").and_then(|v| v.as_array_mut()) {
                            parts.push(json!({ "text": text }));
                            continue;
                        }
                    }
                }
                contents.push(json!({
                    "role": "user",
                    "parts": [{ "text": text }]
                }));
            }
            "assistant" => {
                let mut parts = Vec::new();
                if let Some(text) = m.get("content").and_then(|v| v.as_str()) {
                    if !text.is_empty() {
                        parts.push(json!({ "text": text }));
                    }
                }
                if let Some(tcs) = m.get("tool_calls").and_then(|v| v.as_array()) {
                    for tc in tcs {
                        let id = tc.get("id").and_then(|v| v.as_str()).unwrap_or("call");
                        let func = tc.get("function").unwrap_or(&Value::Null);
                        let name = func.get("name").and_then(|v| v.as_str()).unwrap_or("");
                        call_names.insert(id.to_string(), name.to_string());
                        let args_raw = func
                            .get("arguments")
                            .and_then(|v| v.as_str())
                            .unwrap_or("{}");
                        let args_val: Value = serde_json::from_str(args_raw).unwrap_or(json!({}));
                        parts.push(json!({
                            "functionCall": { "name": name, "args": args_val }
                        }));
                    }
                }
                if !parts.is_empty() {
                    if let Some(last) = contents.last_mut() {
                        if last.get("role").and_then(|v| v.as_str()) == Some("model") {
                            if let Some(arr) = last.get_mut("parts").and_then(|v| v.as_array_mut()) {
                                arr.extend(parts);
                                continue;
                            }
                        }
                    }
                    contents.push(json!({ "role": "model", "parts": parts }));
                }
            }
            "tool" => {
                let id = m.get("tool_call_id").and_then(|v| v.as_str()).unwrap_or("");
                let name = call_names
                    .get(id)
                    .cloned()
                    .unwrap_or_else(|| "tool".to_string());
                let text = m.get("content").and_then(|v| v.as_str()).unwrap_or("");
                let part = json!({
                    "functionResponse": {
                        "name": name,
                        "response": { "content": text }
                    }
                });
                let append_to_prev = contents
                    .last()
                    .and_then(|c| c.get("role").and_then(|r| r.as_str()))
                    == Some("user")
                    && contents
                        .last()
                        .and_then(|c| c.get("parts").and_then(|p| p.as_array()))
                        .is_some_and(|arr| arr.iter().any(|p| p.get("functionResponse").is_some()));
                if append_to_prev {
                    if let Some(parts_arr) = contents
                        .last_mut()
                        .and_then(|c| c.get_mut("parts"))
                        .and_then(|p| p.as_array_mut())
                    {
                        parts_arr.push(part);
                    }
                } else {
                    contents.push(json!({
                        "role": "user",
                        "parts": [part]
                    }));
                }
            }
            _ => {}
        }
    }

    let decls: Vec<Value> = tools
        .iter()
        .filter_map(|t| {
            let f = t.get("function")?;
            Some(json!({
                "name": f.get("name")?,
                "description": f.get("description").and_then(|v| v.as_str()).unwrap_or(""),
                "parameters": f.get("parameters").cloned().unwrap_or_else(|| json!({"type": "object", "properties": {}}))
            }))
        })
        .collect();

    let mut body = json!({
        "contents": contents,
        "generationConfig": {
            "maxOutputTokens": ep.capabilities.max_output_tokens
        }
    });
    if !system_parts.is_empty() {
        body["systemInstruction"] = json!({ "parts": system_parts });
    }
    if ep.capabilities.supports_tools && !decls.is_empty() {
        body["tools"] = json!([{ "functionDeclarations": decls }]);
    }
    body
}

async fn send_gemini(
    client: &Client,
    ep: &LlmEndpoint,
    messages: &[Value],
    tools: &[Value],
    mut on_delta: Option<&mut (dyn FnMut(&str) + Send)>,
    abort: Option<&AtomicBool>,
) -> Result<LlmTurnResponse, SendErr> {
    let stream = ep.capabilities.supports_streaming;
    let action = if stream {
        "streamGenerateContent?alt=sse"
    } else {
        "generateContent"
    };
    let root = trim_trailing_api_prefix(&ep.base_url, "/v1beta");
    let url = format!("{root}/v1beta/models/{}:{}", ep.model, action);
    let payload = build_gemini_request(ep, messages, tools);
    let mut req = client.post(&url).json(&payload);
    if let Some(key) = &ep.api_key {
        if !key.is_empty() {
            req = req.header("x-goog-api-key", key);
        }
    }
    let resp = send_with_abort(req, abort, timeout_duration()).await?;
    let status = resp.status();
    if !status.is_success() {
        let retry_after = resp
            .headers()
            .get("retry-after")
            .and_then(|v| v.to_str().ok())
            .map(|s| s.to_string());
        let body = tokio::time::timeout(timeout_duration(), resp.text())
            .await
            .ok()
            .and_then(|r| r.ok())
            .unwrap_or_default();
        let msg = format!(
            "Gemini HTTP {status}: {}",
            crate::security::scrub_secrets_in_text(&body)
        );
        return if is_retryable_status(status) {
            Err(SendErr::Retryable { msg, retry_after })
        } else {
            Err(SendErr::Fatal(msg))
        };
    }

    let content_type = resp
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();
    if !stream || content_type.contains("application/json") {
        let body: Value = tokio::select! {
            biased;
            _ = wait_for_abort(abort) => return Err(SendErr::Fatal("aborted".into())),
            res = tokio::time::timeout(timeout_duration(), resp.json()) => match res {
                Ok(Ok(v)) => v,
                Ok(Err(e)) => return Err(SendErr::Fatal(e.to_string())),
                Err(_) => return Err(SendErr::Fatal("Gemini response body timed out".into())),
            }
        };
        return parse_gemini_chunk(&body, on_delta).map_err(SendErr::Fatal);
    }

    let mut byte_stream = resp.bytes_stream();
    let idle_timeout = timeout_duration();
    let mut raw_buf: Vec<u8> = Vec::new();
    let mut content = String::new();
    let mut tool_calls: Vec<NormalizedToolCall> = Vec::new();
    let mut next_call_idx: usize = 0;
    let mut finish_reason = "stop".to_string();
    let mut usage = None;

    let mut process_gemini_line = |line: &str| -> Result<(), String> {
        let Some(data) = line.trim().strip_prefix("data:") else {
            return Ok(());
        };
        let Ok(ev) = serde_json::from_str::<Value>(data.trim()) else {
            return Ok(());
        };
        if let Some(err_msg) = format_sse_error(&ev, "Gemini stream error") {
            return Err(err_msg);
        }
        let cb = on_delta
            .as_mut()
            .map(|f| &mut **f as &mut (dyn FnMut(&str) + Send));
        if let Ok(mut parsed) = parse_gemini_chunk(&ev, cb) {
            content.push_str(&parsed.content);
            for tc in &mut parsed.tool_calls {
                tc.id = format!("gemini_call_{}_{}", next_call_idx, tc.name);
                next_call_idx += 1;
            }
            tool_calls.extend(parsed.tool_calls);
            if parsed.finish_reason != "stop" {
                finish_reason = parsed.finish_reason;
            }
            if parsed.usage.is_some() {
                usage = parsed.usage;
            }
        }
        Ok(())
    };

    while let Some(chunk) = next_chunk_with_abort(&mut byte_stream, abort, idle_timeout)
        .await
        .map_err(SendErr::Fatal)?
    {
        if raw_buf.len() + chunk.len() > MAX_SSE_BUF_BYTES {
            return Err(SendErr::Fatal(
                "Gemini SSE line buffer exceeded 16 MiB".into(),
            ));
        }
        raw_buf.extend_from_slice(&chunk);
        while let Some(pos) = raw_buf.iter().position(|&b| b == b'\n') {
            let line_bytes: Vec<u8> = raw_buf.drain(..=pos).collect();
            let line = String::from_utf8_lossy(&line_bytes);
            process_gemini_line(&line).map_err(SendErr::Fatal)?;
        }
    }
    if !raw_buf.is_empty() {
        let trailing = String::from_utf8_lossy(&raw_buf);
        process_gemini_line(&trailing).map_err(SendErr::Fatal)?;
    }

    Ok(LlmTurnResponse {
        content,
        tool_calls,
        finish_reason,
        usage,
    })
}

pub fn parse_gemini_chunk(
    body: &Value,
    mut on_delta: Option<&mut (dyn FnMut(&str) + Send)>,
) -> Result<LlmTurnResponse, String> {
    if let Some(err_msg) = format_sse_error(body, "Gemini error") {
        return Err(err_msg);
    }
    let usage = body.get("usageMetadata").map(|u| TokenUsage {
        prompt_tokens: u
            .get("promptTokenCount")
            .and_then(|v| v.as_u64())
            .unwrap_or(0),
        completion_tokens: u
            .get("candidatesTokenCount")
            .and_then(|v| v.as_u64())
            .unwrap_or(0),
        total_tokens: u
            .get("totalTokenCount")
            .and_then(|v| v.as_u64())
            .unwrap_or(0),
        cache_read_tokens: u
            .get("cachedContentTokenCount")
            .and_then(|v| v.as_u64())
            .unwrap_or(0),
        cache_creation_tokens: 0,
    });
    let Some(cand) = body
        .get("candidates")
        .and_then(|c| c.as_array())
        .and_then(|a| a.first())
    else {
        if usage.is_some() {
            return Ok(LlmTurnResponse {
                content: String::new(),
                tool_calls: Vec::new(),
                finish_reason: "stop".into(),
                usage,
            });
        }
        return Err("Gemini returned no candidates".to_string());
    };
    let mut content = String::new();
    let mut tool_calls = Vec::new();
    if let Some(parts) = cand
        .get("content")
        .and_then(|c| c.get("parts"))
        .and_then(|p| p.as_array())
    {
        for (idx, p) in parts.iter().enumerate() {
            if p.get("thought").and_then(|v| v.as_bool()) == Some(true) {
                continue;
            }
            if let Some(t) = p.get("text").and_then(|v| v.as_str()) {
                content.push_str(t);
                if let Some(cb) = on_delta.as_mut() {
                    cb(t);
                }
            }
            if let Some(fc) = p.get("functionCall") {
                let name = fc
                    .get("name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let args = fc.get("args").cloned().unwrap_or(json!({}));
                tool_calls.push(NormalizedToolCall {
                    id: format!("gemini_call_{idx}_{name}"),
                    name,
                    arguments: args.to_string(),
                });
            }
        }
    }
    let finish_reason = cand
        .get("finishReason")
        .and_then(|v| v.as_str())
        .unwrap_or("stop")
        .to_string();
    Ok(LlmTurnResponse {
        content,
        tool_calls,
        finish_reason,
        usage,
    })
}

pub fn update_default_model(model: &str) -> Result<LlmEndpoint, String> {
    let mut reg = crate::config_cmd::read_providers_document()?;
    let assignments = reg
        .as_object_mut()
        .and_then(|o| o.get_mut("assignments"))
        .and_then(|a| a.as_object_mut())
        .ok_or_else(|| "providers.json missing assignments".to_string())?;
    let default = assignments
        .get_mut("default")
        .and_then(|d| d.as_object_mut())
        .ok_or_else(|| "no default assignment in providers.json".to_string())?;
    default.insert("model".into(), json!(model));
    crate::config_cmd::write_providers_document(&reg)?;
    resolve_endpoint()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_openai_tool_call_response_and_streams_text() {
        let body = json!({
            "choices": [{
                "finish_reason": "tool_calls",
                "message": {
                    "role": "assistant",
                    "content": "Checking file",
                    "tool_calls": [{
                        "id": "call_1",
                        "type": "function",
                        "function": { "name": "read_file", "arguments": "{\"path\":\"a.txt\"}" }
                    }]
                }
            }],
            "usage": { "prompt_tokens": 10, "completion_tokens": 5, "total_tokens": 15 }
        });
        let mut streamed = String::new();
        let mut cb = |chunk: &str| streamed.push_str(chunk);
        let parsed = parse_openai_json(&body, Some(&mut cb)).unwrap();
        assert_eq!(streamed, "Checking file");
        assert_eq!(parsed.tool_calls.len(), 1);
        assert_eq!(parsed.tool_calls[0].name, "read_file");
        assert_eq!(parsed.usage.unwrap().total_tokens, 15);
    }

    #[test]
    fn builds_and_parses_anthropic_and_gemini_formats() {
        let ep = LlmEndpoint {
            id: "ant".into(),
            name: "Anthropic".into(),
            kind: ProviderKind::Anthropic,
            base_url: "https://api.anthropic.com".into(),
            model: "claude-3-7-sonnet-latest".into(),
            api_key: Some("sk".into()),
            capabilities: detect_capabilities(
                ProviderKind::Anthropic,
                "claude-3-7-sonnet-latest",
                None,
            ),
        };
        let msgs = vec![
            json!({"role": "system", "content": "sys"}),
            json!({"role": "user", "content": "hi"}),
            json!({
                "role": "assistant",
                "content": null,
                "tool_calls": [{"id": "c1", "type": "function", "function": {"name": "read_file", "arguments": "{\"path\":\"x\"}"}}]
            }),
            json!({"role": "tool", "tool_call_id": "c1", "content": "ok"}),
        ];
        let tools = vec![json!({
            "type": "function",
            "function": {
                "name": "read_file",
                "description": "Read a file",
                "parameters": { "type": "object", "properties": { "path": { "type": "string" } } }
            }
        })];
        let oai_req = build_openai_request(&ep, &msgs, &tools, true);
        assert_eq!(oai_req["stream_options"]["include_usage"], true);

        let msgs_multi = vec![
            json!({"role": "system", "content": "sys"}),
            json!({"role": "user", "content": "hi"}),
            json!({
                "role": "assistant",
                "content": null,
                "tool_calls": [
                    {"id": "c1", "type": "function", "function": {"name": "read_file", "arguments": "{\"path\":\"x\"}"}},
                    {"id": "c2", "type": "function", "function": {"name": "read_file", "arguments": "{\"path\":\"y\"}"}}
                ]
            }),
            json!({"role": "tool", "tool_call_id": "c1", "content": "ok1"}),
            json!({"role": "tool", "tool_call_id": "c2", "content": "ok2"}),
        ];
        let req = build_anthropic_request(&ep, &msgs_multi, &tools, false);
        assert_eq!(req["system"][0]["text"], "sys");
        assert_eq!(req["system"][0]["cache_control"]["type"], "ephemeral");
        assert_eq!(req["tools"][0]["cache_control"]["type"], "ephemeral");
        assert_eq!(req["messages"][2]["content"][0]["type"], "tool_result");
        assert_eq!(req["messages"][2]["content"].as_array().unwrap().len(), 2);

        let resp = parse_anthropic_json(
            &json!({
                "stop_reason": "tool_use",
                "content": [
                    { "type": "text", "text": "Sure" },
                    { "type": "tool_use", "id": "tu_1", "name": "git_status", "input": {} }
                ]
            }),
            None,
        )
        .unwrap();
        assert_eq!(resp.content, "Sure");
        assert_eq!(resp.tool_calls[0].name, "git_status");

        let gem_req = build_gemini_request(&ep, &msgs_multi, &tools);
        assert_eq!(gem_req["systemInstruction"]["parts"][0]["text"], "sys");
        assert_eq!(gem_req["contents"][2]["parts"].as_array().unwrap().len(), 2);
        let gem_resp = parse_gemini_chunk(
            &json!({
                "candidates": [{
                    "finishReason": "STOP",
                    "content": { "parts": [{ "text": "Hello" }] }
                }]
            }),
            None,
        )
        .unwrap();
        assert_eq!(gem_resp.content, "Hello");
    }

    #[test]
    fn provider_request_builders_enforce_single_leading_system_and_coalesce_user_turns() {
        let ep = LlmEndpoint {
            id: "local".into(),
            name: "Local".into(),
            kind: ProviderKind::OpenAiCompatible,
            base_url: "http://127.0.0.1:4000".into(),
            model: "qwen-9b".into(),
            api_key: None,
            capabilities: detect_capabilities(ProviderKind::OpenAiCompatible, "qwen-9b", None),
        };
        let malformed = vec![
            json!({"role": "system", "content": "base"}),
            json!({"role": "system", "content": "skill"}),
            json!({"role": "user", "content": "scan"}),
            json!({
                "role": "assistant",
                "content": null,
                "tool_calls": [{"id": "c1", "type": "function", "function": {"name": "read_file", "arguments": "{\"path\":\"a.tf\"}"}}]
            }),
            json!({"role": "tool", "tool_call_id": "c1", "content": "body"}),
            json!({"role": "system", "content": "Loop guard triggered"}),
            json!({"role": "user", "content": "hi"}),
        ];

        // 1. OpenAI-compatible: single system message at index 0, none after.
        let oai = build_openai_request(&ep, &malformed, &[], true);
        let oai_msgs = oai["messages"].as_array().unwrap();
        assert_eq!(oai_msgs[0]["role"], "system");
        assert!(oai_msgs[0]["content"].as_str().unwrap().contains("base"));
        assert!(oai_msgs[0]["content"].as_str().unwrap().contains("skill"));
        assert!(!oai_msgs[0]["content"]
            .as_str()
            .unwrap()
            .contains("Loop guard"));
        assert!(oai_msgs[1..]
            .iter()
            .all(|m| m.get("role").and_then(|r| r.as_str()) != Some("system")));

        // 2. Anthropic: single system block without demoted notice, strict user/assistant alternation.
        let anth = build_anthropic_request(&ep, &malformed, &[], false);
        assert!(!anth["system"][0]["text"]
            .as_str()
            .unwrap()
            .contains("Loop guard"));
        let anth_msgs = anth["messages"].as_array().unwrap();
        // Expect: [user("scan"), assistant(tool_use), user([tool_result, text(notice), text("hi")])]
        assert_eq!(anth_msgs.len(), 3);
        assert_eq!(anth_msgs[0]["role"], "user");
        assert_eq!(anth_msgs[1]["role"], "assistant");
        assert_eq!(anth_msgs[2]["role"], "user");
        let last_blocks = anth_msgs[2]["content"].as_array().unwrap();
        assert_eq!(last_blocks.len(), 3);
        assert_eq!(last_blocks[0]["type"], "tool_result");
        assert_eq!(last_blocks[1]["type"], "text");
        assert!(last_blocks[1]["text"]
            .as_str()
            .unwrap()
            .contains("Loop guard"));
        assert_eq!(last_blocks[2]["text"], "hi");

        // 3. Gemini: single systemInstruction without demoted notice, adjacent user turns coalesced.
        let gem = build_gemini_request(&ep, &malformed, &[]);
        let gem_sys = gem["systemInstruction"]["parts"][0]["text"]
            .as_str()
            .unwrap();
        assert!(!gem_sys.contains("Loop guard"));
        let gem_contents = gem["contents"].as_array().unwrap();
        assert_eq!(gem_contents.len(), 3);
        assert_eq!(gem_contents[0]["role"], "user");
        assert_eq!(gem_contents[1]["role"], "model");
        assert_eq!(gem_contents[2]["role"], "user");
        assert_eq!(gem_contents[2]["parts"].as_array().unwrap().len(), 3);
    }

    #[test]
    fn openai_sse_streams_reasoning_without_polluting_content() {
        let mut content = String::new();
        let mut finish_reason = "stop".to_string();
        let mut calls = BTreeMap::new();
        let mut usage = None;
        let mut streamed = String::new();
        let mut cb = |chunk: &str| streamed.push_str(chunk);
        let mut on_delta: Option<&mut (dyn FnMut(&str) + Send)> = Some(&mut cb);

        handle_openai_sse_line(
            r#"data: {"choices":[{"delta":{"reasoning_content":"checking terraform modules"}}]}"#,
            &mut content,
            &mut finish_reason,
            &mut calls,
            &mut usage,
            &mut on_delta,
        )
        .unwrap();
        handle_openai_sse_line(
            r#"data: {"choices":[{"delta":{"content":"Found 20 files."},"finish_reason":"stop"}]}"#,
            &mut content,
            &mut finish_reason,
            &mut calls,
            &mut usage,
            &mut on_delta,
        )
        .unwrap();

        assert_eq!(content, "Found 20 files.");
        assert!(streamed.contains("<think>checking terraform modules</think>"));
        assert!(streamed.contains("Found 20 files."));
    }

    #[test]
    fn no_think_env_sets_provider_appropriate_disable_flag() {
        let _guard = crate::security::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let prev = std::env::var("CHAMP_NO_THINK").ok();

        let ollama_ep = LlmEndpoint {
            id: "o".into(),
            name: "Ollama".into(),
            kind: ProviderKind::Ollama,
            base_url: "http://127.0.0.1:11434".into(),
            model: "qwen3:9b".into(),
            api_key: None,
            capabilities: detect_capabilities(ProviderKind::Ollama, "qwen3:9b", None),
        };
        let oai_ep = LlmEndpoint {
            id: "l".into(),
            name: "LiteLLM".into(),
            kind: ProviderKind::OpenAiCompatible,
            base_url: "http://127.0.0.1:4000".into(),
            model: "qwen-9b".into(),
            api_key: None,
            capabilities: detect_capabilities(ProviderKind::OpenAiCompatible, "qwen-9b", None),
        };
        let msgs = vec![json!({"role": "user", "content": "scan"})];

        std::env::remove_var("CHAMP_NO_THINK");
        assert!(build_openai_request(&ollama_ep, &msgs, &[], true)
            .get("think")
            .is_none());
        assert!(build_openai_request(&oai_ep, &msgs, &[], true)
            .get("chat_template_kwargs")
            .is_none());

        std::env::set_var("CHAMP_NO_THINK", "1");
        assert_eq!(
            build_openai_request(&ollama_ep, &msgs, &[], true)["think"],
            json!(false)
        );
        assert_eq!(
            build_openai_request(&oai_ep, &msgs, &[], true)["chat_template_kwargs"]
                ["enable_thinking"],
            json!(false)
        );

        match prev {
            Some(v) => std::env::set_var("CHAMP_NO_THINK", v),
            None => std::env::remove_var("CHAMP_NO_THINK"),
        }
    }

    #[test]
    fn xml_tool_call_fallback_parses_valid_calls_and_preserves_prose() {
        let reply = "Let me check.\n<tool_call><name>repo_map</name><arguments>{\"path\":\"src\"}</arguments></tool_call>\n<tool_call><name>bad</name><arguments>{not-json</arguments></tool_call>";
        let (clean, calls) = parse_xml_tool_calls(reply);
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].name, "repo_map");
        assert_eq!(calls[0].arguments, "{\"path\":\"src\"}");
        assert!(clean.contains("Let me check."));
        assert!(clean.contains("<tool_call><name>bad</name>"));

        let prompt = render_xml_tools_prompt(&[json!({
            "type": "function",
            "function": { "name": "repo_map", "description": "map repo", "parameters": { "type": "object" } }
        })]);
        assert!(prompt.contains("repo_map"));
        assert!(prompt.contains("<tool_call>"));
    }

    #[test]
    fn detects_malformed_tool_json_http_500_for_xml_fallback() {
        assert!(should_fallback_to_xml_tools(
            StatusCode::INTERNAL_SERVER_ERROR,
            r#"{"error":{"code":500,"message":"Failed to parse tool call arguments as JSON: unexpected end of input"}}"#
        ));
        assert!(should_fallback_to_xml_tools(
            StatusCode::BAD_REQUEST,
            r#"{"error":{"message":"registry.ollama.ai/library/model does not support tools"}}"#
        ));
        assert!(should_fallback_to_xml_tools(
            StatusCode::UNPROCESSABLE_ENTITY,
            r#"{"error":"tool calling is not supported by this model"}"#
        ));
        assert!(should_fallback_to_xml_tools(
            StatusCode::NOT_IMPLEMENTED,
            r#"{"error":"function calling is not supported"}"#
        ));
        assert!(!should_fallback_to_xml_tools(
            StatusCode::INTERNAL_SERVER_ERROR,
            r#"{"error":{"message":"out of memory"}}"#
        ));
        assert!(!should_fallback_to_xml_tools(
            StatusCode::BAD_REQUEST,
            r#"{"error":{"message":"context length exceeded"}}"#
        ));
    }

    #[test]
    fn build_openai_request_flattens_tool_history_and_keeps_single_system_for_non_tool_model() {
        let mut caps = detect_capabilities(ProviderKind::OpenAiCompatible, "gemma-12b", None);
        caps.supports_tools = false;
        let ep = LlmEndpoint {
            id: "ep_gemma".into(),
            name: "Gemma".into(),
            kind: ProviderKind::OpenAiCompatible,
            base_url: "http://127.0.0.1:8000".into(),
            model: "gemma-12b".into(),
            api_key: None,
            capabilities: caps,
        };
        let msgs = vec![
            json!({ "role": "system", "content": "You are Champ." }),
            json!({ "role": "user", "content": "check cargo" }),
            json!({
                "role": "assistant",
                "content": Value::Null,
                "tool_calls": [{
                    "id": "call_1",
                    "type": "function",
                    "function": { "name": "read_file", "arguments": "{\"path\":\"Cargo.toml\"}" }
                }]
            }),
            json!({ "role": "tool", "tool_call_id": "call_1", "content": "[package]\nname=\"app\"" }),
            json!({ "role": "user", "content": "now summarize" }),
        ];
        let tools = vec![json!({
            "type": "function",
            "function": { "name": "read_file", "description": "Read a file", "parameters": { "type": "object" } }
        })];

        let payload = build_openai_request(&ep, &msgs, &tools, true);
        assert!(payload.get("tools").is_none());
        let wire = payload["messages"].as_array().unwrap();
        let system_count = wire.iter().filter(|m| m["role"] == "system").count();
        assert_eq!(system_count, 1, "must keep a single leading system message");
        assert_eq!(wire[0]["role"], "system");
        let sys_text = wire[0]["content"].as_str().unwrap();
        assert!(sys_text.contains("read_file"));
        assert!(sys_text.contains("You are Champ."));
        assert!(
            wire.iter().all(|m| m["role"] != "tool" && m.get("tool_calls").is_none()),
            "non-tool model must not receive tool roles or tool_calls: {wire:?}"
        );
        // Tool result + next user message should coalesce into a single user message.
        assert_eq!(wire.last().unwrap()["role"], "user");
        let last_user = wire.last().unwrap()["content"].as_str().unwrap();
        assert!(last_user.contains("[Tool result (call_1)]"));
        assert!(last_user.contains("now summarize"));
    }

    #[test]
    fn build_anthropic_request_sanitizes_tool_ids_and_coalesces_assistant_turns() {
        let ep = LlmEndpoint {
            id: "anth".into(),
            name: "Anthropic".into(),
            kind: ProviderKind::Anthropic,
            base_url: "https://api.anthropic.com".into(),
            model: "claude-3-7-sonnet-latest".into(),
            api_key: None,
            capabilities: detect_capabilities(
                ProviderKind::Anthropic,
                "claude-3-7-sonnet-latest",
                None,
            ),
        };
        let msgs = vec![
            json!({ "role": "user", "content": "check" }),
            json!({
                "role": "assistant",
                "content": "reading",
                "tool_calls": [{
                    "id": "functions.read_file:0",
                    "type": "function",
                    "function": { "name": "read_file", "arguments": "{\"path\":\"a.rs\"}" }
                }]
            }),
            json!({ "role": "tool", "tool_call_id": "functions.read_file:0", "content": "fn main() {}" }),
            json!({ "role": "assistant", "content": "part 1" }),
            json!({ "role": "assistant", "content": "part 2" }),
        ];

        let payload = build_anthropic_request(&ep, &msgs, &[], true);
        let wire = payload["messages"].as_array().unwrap();
        let tool_use_id = wire[1]["content"][1]["id"].as_str().unwrap();
        let tool_res_id = wire[2]["content"][0]["tool_use_id"].as_str().unwrap();
        assert_eq!(tool_use_id, tool_res_id);
        assert!(
            tool_use_id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-'),
            "Anthropic tool id must be sanitized: {tool_use_id}"
        );
        // Consecutive assistant turns must coalesce into one assistant message.
        assert_eq!(wire.len(), 4, "wire={wire:?}");
        assert_eq!(wire[3]["role"], "assistant");
        assert_eq!(wire[3]["content"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn build_gemini_request_coalesces_consecutive_model_turns() {
        let ep = LlmEndpoint {
            id: "gem".into(),
            name: "Gemini".into(),
            kind: ProviderKind::Gemini,
            base_url: "https://generativelanguage.googleapis.com".into(),
            model: "gemini-2.5-pro".into(),
            api_key: None,
            capabilities: detect_capabilities(ProviderKind::Gemini, "gemini-2.5-pro", None),
        };
        let msgs = vec![
            json!({ "role": "user", "content": "hi" }),
            json!({ "role": "assistant", "content": "first" }),
            json!({ "role": "assistant", "content": "second" }),
            json!({ "role": "user", "content": "next" }),
        ];
        let payload = build_gemini_request(&ep, &msgs, &[]);
        let contents = payload["contents"].as_array().unwrap();
        assert_eq!(contents.len(), 3, "contents={contents:?}");
        assert_eq!(contents[1]["role"], "model");
        assert_eq!(contents[1]["parts"].as_array().unwrap().len(), 2);
    }
}
