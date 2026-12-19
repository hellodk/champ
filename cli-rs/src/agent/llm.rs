//! Multi-provider LLM HTTP client with streaming SSE, retries/backoff, and timeouts.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use futures_util::StreamExt;
use reqwest::{Client, StatusCode};
use serde_json::{json, Value};

pub use super::providers::{
    detect_capabilities, list_configured_models, resolve_endpoint,
    resolve_endpoint_with_overrides, switch_endpoint_model, LlmEndpoint, ModelCapabilities,
    ProviderKind,
};

#[derive(Debug, Clone, Default)]
pub struct TokenUsage {
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    pub total_tokens: u64,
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

fn timeout_duration() -> Duration {
    let secs = std::env::var("CHAMP_LLM_TIMEOUT_SECS")
        .ok()
        .and_then(|s| s.parse::<u64>().ok())
        .filter(|&n| n > 0)
        .unwrap_or(120);
    Duration::from_secs(secs)
}

fn max_retries() -> u32 {
    std::env::var("CHAMP_LLM_MAX_RETRIES")
        .ok()
        .and_then(|s| s.parse::<u32>().ok())
        .unwrap_or(3)
}

fn is_retryable_status(status: StatusCode) -> bool {
    matches!(
        status.as_u16(),
        408 | 429 | 500 | 502 | 503 | 504 | 529
    )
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
pub async fn chat(
    ep: &LlmEndpoint,
    messages: &[Value],
    tools: &[Value],
) -> Result<Value, String> {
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
    let client = Client::builder()
        .timeout(timeout_duration())
        .build()
        .map_err(|e| e.to_string())?;
    let retries = max_retries();
    let mut attempt = 0u32;

    loop {
        if abort.is_some_and(|a| a.load(Ordering::SeqCst)) {
            return Err("aborted".into());
        }
        let cb = match on_delta {
            Some(ref mut f) => Some(&mut **f as &mut (dyn FnMut(&str) + Send)),
            None => None,
        };
        let outcome = match ep.kind {
            ProviderKind::Anthropic => send_anthropic(&client, ep, messages, tools, cb, abort).await,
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

pub fn build_openai_request(
    ep: &LlmEndpoint,
    messages: &[Value],
    tools: &[Value],
    stream: bool,
) -> Value {
    let mut payload = json!({
        "model": ep.model,
        "messages": messages,
        "stream": stream
    });
    if stream {
        payload["stream_options"] = json!({ "include_usage": true });
    }
    if ep.capabilities.supports_tools && !tools.is_empty() {
        payload["tools"] = Value::Array(tools.to_vec());
    }
    payload
}

async fn send_openai(
    client: &Client,
    ep: &LlmEndpoint,
    messages: &[Value],
    tools: &[Value],
    on_delta: Option<&mut (dyn FnMut(&str) + Send)>,
    abort: Option<&AtomicBool>,
) -> Result<LlmTurnResponse, SendErr> {
    let trimmed_base = ep.base_url.trim_end_matches('/');
    let url = if trimmed_base.ends_with("/v1") {
        format!("{trimmed_base}/chat/completions")
    } else {
        format!("{trimmed_base}/v1/chat/completions")
    };
    let stream = ep.capabilities.supports_streaming;
    let payload = build_openai_request(ep, messages, tools, stream);
    let mut req = client.post(&url).json(&payload);
    if let Some(key) = &ep.api_key {
        if !key.is_empty() {
            req = req.bearer_auth(key);
        }
    }
    let resp = req.send().await.map_err(|e| SendErr::Retryable {
        msg: e.to_string(),
        retry_after: None,
    })?;
    let status = resp.status();
    if !status.is_success() {
        let retry_after = resp
            .headers()
            .get("retry-after")
            .and_then(|v| v.to_str().ok())
            .map(|s| s.to_string());
        let body = resp.text().await.unwrap_or_default();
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
        let body: Value = resp
            .json()
            .await
            .map_err(|e| SendErr::Fatal(e.to_string()))?;
        return parse_openai_json(&body, on_delta).map_err(SendErr::Fatal);
    }

    parse_openai_sse(resp, on_delta, abort)
        .await
        .map_err(SendErr::Fatal)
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
        TokenUsage {
            prompt_tokens,
            completion_tokens,
            total_tokens: if raw_total > 0 {
                raw_total
            } else {
                prompt_tokens + completion_tokens
            },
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

async fn parse_openai_sse(
    resp: reqwest::Response,
    mut on_delta: Option<&mut (dyn FnMut(&str) + Send)>,
    abort: Option<&AtomicBool>,
) -> Result<LlmTurnResponse, String> {
    let mut stream = resp.bytes_stream();
    let mut raw_buf: Vec<u8> = Vec::new();
    let mut content = String::new();
    let mut finish_reason = "stop".to_string();
    let mut calls: BTreeMap<usize, PartialToolCall> = BTreeMap::new();
    let mut usage: Option<TokenUsage> = None;

    while let Some(chunk_res) = stream.next().await {
        if abort.is_some_and(|a| a.load(Ordering::SeqCst)) {
            return Err("aborted".into());
        }
        let chunk = chunk_res.map_err(|e| e.to_string())?;
        raw_buf.extend_from_slice(&chunk);
        while let Some(pos) = raw_buf.iter().position(|&b| b == b'\n') {
            let line_bytes: Vec<u8> = raw_buf.drain(..=pos).collect();
            let line = String::from_utf8_lossy(&line_bytes).trim().to_string();
            if line.is_empty() || line.starts_with(':') {
                continue;
            }
            let Some(data) = line.strip_prefix("data:") else {
                continue;
            };
            let data = data.trim();
            if data == "[DONE]" {
                break;
            }
            let Ok(ev) = serde_json::from_str::<Value>(data) else {
                continue;
            };
            if let Some(u) = ev.get("usage").filter(|v| v.is_object()) {
                let prompt_tokens = u.get("prompt_tokens").and_then(|v| v.as_u64()).unwrap_or(0);
                let completion_tokens = u
                    .get("completion_tokens")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0);
                let raw_total = u.get("total_tokens").and_then(|v| v.as_u64()).unwrap_or(0);
                usage = Some(TokenUsage {
                    prompt_tokens,
                    completion_tokens,
                    total_tokens: if raw_total > 0 {
                        raw_total
                    } else {
                        prompt_tokens + completion_tokens
                    },
                });
            }
            let Some(choice) = ev
                .get("choices")
                .and_then(|c| c.as_array())
                .and_then(|a| a.first())
            else {
                continue;
            };
            if let Some(fr) = choice.get("finish_reason").and_then(|v| v.as_str()) {
                finish_reason = fr.to_string();
            }
            let Some(delta) = choice.get("delta") else {
                continue;
            };
            if let Some(text) = delta.get("content").and_then(|v| v.as_str()) {
                if !text.is_empty() {
                    content.push_str(text);
                    if let Some(cb) = on_delta.as_mut() {
                        cb(text);
                    }
                }
            }
            if let Some(tc_arr) = delta.get("tool_calls").and_then(|v| v.as_array()) {
                for tc in tc_arr {
                    let idx = tc.get("index").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
                    let entry = calls.entry(idx).or_default();
                    if let Some(id) = tc.get("id").and_then(|v| v.as_str()).filter(|s| !s.is_empty()) {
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
        }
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
pub fn build_anthropic_request(
    ep: &LlmEndpoint,
    messages: &[Value],
    tools: &[Value],
    stream: bool,
) -> Value {
    let mut system_parts = Vec::new();
    let mut out_msgs = Vec::new();

    for m in messages {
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
                        let id = tc.get("id").and_then(|v| v.as_str()).unwrap_or("call");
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
                    blocks.push(json!({ "type": "text", "text": "" }));
                }
                out_msgs.push(json!({ "role": "assistant", "content": blocks }));
            }
            "tool" => {
                let id = m
                    .get("tool_call_id")
                    .and_then(|v| v.as_str())
                    .unwrap_or("call");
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
    let url = format!("{}/v1/messages", ep.base_url.trim_end_matches('/'));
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
    let resp = req.send().await.map_err(|e| SendErr::Retryable {
        msg: e.to_string(),
        retry_after: None,
    })?;
    let status = resp.status();
    if !status.is_success() {
        let retry_after = resp
            .headers()
            .get("retry-after")
            .and_then(|v| v.to_str().ok())
            .map(|s| s.to_string());
        let body = resp.text().await.unwrap_or_default();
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
        let body: Value = resp
            .json()
            .await
            .map_err(|e| SendErr::Fatal(e.to_string()))?;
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
        }
    });
    Ok(LlmTurnResponse {
        content,
        tool_calls,
        finish_reason,
        usage,
    })
}

async fn parse_anthropic_sse(
    resp: reqwest::Response,
    mut on_delta: Option<&mut (dyn FnMut(&str) + Send)>,
    abort: Option<&AtomicBool>,
) -> Result<LlmTurnResponse, String> {
    let mut stream = resp.bytes_stream();
    let mut raw_buf: Vec<u8> = Vec::new();
    let mut content = String::new();
    let mut finish_reason = "stop".to_string();
    let mut calls: BTreeMap<usize, PartialToolCall> = BTreeMap::new();
    let mut input_tokens = 0u64;
    let mut output_tokens = 0u64;

    while let Some(chunk_res) = stream.next().await {
        if abort.is_some_and(|a| a.load(Ordering::SeqCst)) {
            return Err("aborted".into());
        }
        let chunk = chunk_res.map_err(|e| e.to_string())?;
        raw_buf.extend_from_slice(&chunk);
        while let Some(pos) = raw_buf.iter().position(|&b| b == b'\n') {
            let line_bytes: Vec<u8> = raw_buf.drain(..=pos).collect();
            let line = String::from_utf8_lossy(&line_bytes).trim().to_string();
            let Some(data) = line.strip_prefix("data:") else {
                continue;
            };
            let Ok(ev) = serde_json::from_str::<Value>(data.trim()) else {
                continue;
            };
            match ev.get("type").and_then(|v| v.as_str()).unwrap_or("") {
                "message_start" => {
                    if let Some(pt) = ev
                        .get("message")
                        .and_then(|m| m.get("usage"))
                        .and_then(|u| u.get("input_tokens"))
                        .and_then(|v| v.as_u64())
                    {
                        input_tokens = pt;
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
                        finish_reason = sr.to_string();
                    }
                    if let Some(ot) = ev
                        .get("usage")
                        .and_then(|u| u.get("output_tokens"))
                        .and_then(|v| v.as_u64())
                    {
                        output_tokens = ot;
                    }
                }
                _ => {}
            }
        }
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
        }),
    })
}

pub fn build_gemini_request(ep: &LlmEndpoint, messages: &[Value], tools: &[Value]) -> Value {
    let mut system_parts = Vec::new();
    let mut contents = Vec::new();
    let mut call_names: BTreeMap<String, String> = BTreeMap::new();

    for m in messages {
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
                    contents.push(json!({ "role": "model", "parts": parts }));
                }
            }
            "tool" => {
                let id = m
                    .get("tool_call_id")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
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
    let url = format!(
        "{}/v1beta/models/{}:{}",
        ep.base_url.trim_end_matches('/'),
        ep.model,
        action
    );
    let payload = build_gemini_request(ep, messages, tools);
    let mut req = client.post(&url).json(&payload);
    if let Some(key) = &ep.api_key {
        if !key.is_empty() {
            req = req.header("x-goog-api-key", key);
        }
    }
    let resp = req.send().await.map_err(|e| SendErr::Retryable {
        msg: e.to_string(),
        retry_after: None,
    })?;
    let status = resp.status();
    if !status.is_success() {
        let retry_after = resp
            .headers()
            .get("retry-after")
            .and_then(|v| v.to_str().ok())
            .map(|s| s.to_string());
        let body = resp.text().await.unwrap_or_default();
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
        let body: Value = resp
            .json()
            .await
            .map_err(|e| SendErr::Fatal(e.to_string()))?;
        return parse_gemini_chunk(&body, on_delta).map_err(SendErr::Fatal);
    }

    let mut byte_stream = resp.bytes_stream();
    let mut raw_buf: Vec<u8> = Vec::new();
    let mut content = String::new();
    let mut tool_calls: Vec<NormalizedToolCall> = Vec::new();
    let mut finish_reason = "stop".to_string();
    let mut usage = None;

    while let Some(chunk_res) = byte_stream.next().await {
        if abort.is_some_and(|a| a.load(Ordering::SeqCst)) {
            return Err(SendErr::Fatal("aborted".into()));
        }
        let chunk = chunk_res.map_err(|e| SendErr::Fatal(e.to_string()))?;
        raw_buf.extend_from_slice(&chunk);
        while let Some(pos) = raw_buf.iter().position(|&b| b == b'\n') {
            let line_bytes: Vec<u8> = raw_buf.drain(..=pos).collect();
            let line = String::from_utf8_lossy(&line_bytes).trim().to_string();
            let Some(data) = line.strip_prefix("data:") else {
                continue;
            };
            let Ok(ev) = serde_json::from_str::<Value>(data.trim()) else {
                continue;
            };
            let cb = match on_delta {
                Some(ref mut f) => Some(&mut **f as &mut (dyn FnMut(&str) + Send)),
                None => None,
            };
            if let Ok(mut parsed) = parse_gemini_chunk(&ev, cb) {
                content.push_str(&parsed.content);
                for tc in &mut parsed.tool_calls {
                    tc.id = format!("gemini_call_{}_{}", tool_calls.len(), tc.name);
                }
                tool_calls.extend(parsed.tool_calls);
                if parsed.finish_reason != "stop" {
                    finish_reason = parsed.finish_reason;
                }
                if parsed.usage.is_some() {
                    usage = parsed.usage;
                }
            }
        }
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
    let cand = body
        .get("candidates")
        .and_then(|c| c.as_array())
        .and_then(|a| a.first())
        .ok_or_else(|| "Gemini returned no candidates".to_string())?;
    let mut content = String::new();
    let mut tool_calls = Vec::new();
    if let Some(parts) = cand
        .get("content")
        .and_then(|c| c.get("parts"))
        .and_then(|p| p.as_array())
    {
        for (idx, p) in parts.iter().enumerate() {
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
    });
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
            capabilities: detect_capabilities(ProviderKind::Anthropic, "claude-3-7-sonnet-latest", None),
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
}
