//! Context window budgeting, automatic/manual compaction, and checkpoint persistence.

use std::path::Path;

use serde_json::{json, Value};

use super::llm::{self, LlmEndpoint};

pub const SUMMARISER_MARKER: &str = "Summarize this conversation";
pub const EMPTY_SUMMARY: &str = "Earlier conversation context not available.";
const TURN_SLICE_CHARS: usize = 300;
const MAX_PROMPT_CHARS: usize = 32_000;
const MIN_KEEP_TAIL: usize = 6;

#[derive(Debug, Clone, Copy)]
pub struct TokenCalibration {
    pub chars_per_token: f64,
    pub samples: usize,
}

impl Default for TokenCalibration {
    fn default() -> Self {
        Self {
            chars_per_token: 4.0,
            samples: 0,
        }
    }
}

impl TokenCalibration {
    pub fn observe(&mut self, messages: &[Value], actual_prompt_tokens: u64) {
        if actual_prompt_tokens < 64 {
            return;
        }
        let total_chars: usize = messages.iter().map(estimate_message_chars).sum();
        if total_chars < 128 {
            return;
        }
        let observed = (total_chars as f64 / actual_prompt_tokens as f64).clamp(2.0, 6.0);
        self.chars_per_token = if self.samples == 0 {
            observed
        } else {
            (self.chars_per_token * 0.7 + observed * 0.3).clamp(2.0, 6.0)
        };
        self.samples += 1;
    }

    pub fn estimate_messages_tokens(&self, messages: &[Value]) -> usize {
        estimate_messages_tokens_calibrated(messages, self.chars_per_token)
    }
}

fn estimate_message_chars(msg: &Value) -> usize {
    let mut chars = 16usize;
    if let Some(s) = msg.get("content").and_then(|v| v.as_str()) {
        chars += s.len();
    } else if let Some(arr) = msg.get("content").and_then(|v| v.as_array()) {
        chars += Value::Array(arr.clone()).to_string().len();
    }
    if let Some(tcs) = msg.get("tool_calls").and_then(|v| v.as_array()) {
        chars += Value::Array(tcs.clone()).to_string().len();
    }
    chars
}

pub fn estimate_message_tokens(msg: &Value) -> usize {
    (estimate_message_chars(msg) / 4).max(1)
}

pub fn estimate_messages_tokens_calibrated(messages: &[Value], chars_per_token: f64) -> usize {
    let cpt = chars_per_token.clamp(2.0, 6.0);
    messages
        .iter()
        .map(|m| ((estimate_message_chars(m) as f64 / cpt).ceil() as usize).max(1))
        .sum()
}

pub fn estimate_messages_tokens(messages: &[Value]) -> usize {
    messages.iter().map(estimate_message_tokens).sum()
}

/// Estimate prompt tokens consumed by serialized tool schemas on every request.
pub fn estimate_tools_tokens(tools: &[Value], chars_per_token: f64) -> usize {
    if tools.is_empty() {
        return 0;
    }
    let cpt = chars_per_token.clamp(2.0, 6.0);
    let chars: usize = tools.iter().map(|t| t.to_string().len()).sum();
    ((chars as f64 / cpt).ceil() as usize).max(1)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ContextOverflowInfo {
    pub prompt_tokens: Option<usize>,
    pub context_limit: Option<usize>,
}

fn parse_json_usize_field(haystack: &str, key: &str) -> Option<usize> {
    let needle = format!("\"{key}\"");
    let pos = haystack.find(&needle)?;
    let rest = haystack[pos + needle.len()..].trim_start();
    let rest = rest.strip_prefix(':')?.trim_start();
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    if digits.is_empty() {
        return None;
    }
    digits.parse::<usize>().ok().filter(|&n| n > 0)
}

fn parse_number_after<'a>(haystack: &'a str, marker: &str) -> Option<usize> {
    let pos = haystack.find(marker)?;
    let rest = haystack[pos + marker.len()..].trim_start();
    let digits: String = rest
        .chars()
        .skip_while(|c| !c.is_ascii_digit())
        .take_while(|c| c.is_ascii_digit())
        .collect();
    if digits.is_empty() {
        return None;
    }
    digits.parse::<usize>().ok().filter(|&n| n > 0)
}

fn parse_paren_tokens_after(haystack: &str, marker: &str) -> Option<usize> {
    let pos = haystack.find(marker)?;
    let rest = &haystack[pos + marker.len()..];
    let open = rest.find('(')?;
    let inside = rest[open + 1..].trim_start();
    let digits: String = inside.chars().take_while(|c| c.is_ascii_digit()).collect();
    if digits.is_empty() {
        return None;
    }
    digits.parse::<usize>().ok().filter(|&n| n > 0)
}

/// Detect provider-agnostic context-window overflow errors (llama.cpp, vLLM,
/// Ollama, LM Studio, OpenAI, Anthropic, Gemini) and extract token counts when present.
pub fn parse_context_overflow(err: &str) -> Option<ContextOverflowInfo> {
    let lower = err.to_ascii_lowercase();
    let is_overflow = lower.contains("exceed_context_size_error")
        || lower.contains("exceeds the available context size")
        || lower.contains("context_length_exceeded")
        || lower.contains("context length exceeded")
        || lower.contains("maximum context length")
        || lower.contains("prompt is too long")
        || lower.contains("input is too long")
        || lower.contains("too many tokens")
        || lower.contains("exceeds the maximum number of tokens")
        || lower.contains("token count exceeds")
        || (lower.contains("input token count") && lower.contains("exceed"))
        || (lower.contains("request too large") && lower.contains("token"));
    if !is_overflow {
        return None;
    }

    let prompt_tokens = parse_json_usize_field(err, "n_prompt_tokens")
        .or_else(|| parse_paren_tokens_after(&lower, "request"))
        .or_else(|| parse_paren_tokens_after(&lower, "input token count"))
        .or_else(|| parse_number_after(&lower, "input token count of "))
        .or_else(|| parse_number_after(&lower, "resulted in "))
        .or_else(|| parse_number_after(&lower, "prompt is too long:"));

    let context_limit = parse_json_usize_field(err, "n_ctx")
        .or_else(|| parse_json_usize_field(err, "max_context_length"))
        .or_else(|| parse_paren_tokens_after(&lower, "available context size"))
        .or_else(|| parse_paren_tokens_after(&lower, "maximum number of tokens allowed"))
        .or_else(|| parse_paren_tokens_after(&lower, "maximum number of tokens"))
        .or_else(|| parse_number_after(&lower, "maximum context length is "))
        .or_else(|| parse_number_after(&lower, "maximum of "))
        .or_else(|| parse_number_after(&lower, "tokens > "));

    Some(ContextOverflowInfo {
        prompt_tokens,
        context_limit,
    })
}

/// Stage-1 observation masking: before triggering lossy LLM summarization, replace old
/// bulky `role: "tool"` outputs outside the protected recent tail with compact placeholders
/// preserving tool metadata and any `.champ/tool-outputs/...` spill pointer.
/// Returns `(masked_count, tokens_reclaimed)`.
pub fn mask_old_tool_observations(
    messages: &mut [Value],
    target_tokens: usize,
    chars_per_token: f64,
    protect_tail: usize,
) -> (usize, usize) {
    const MASK_THRESHOLD_CHARS: usize = 600;
    let before = estimate_messages_tokens_calibrated(messages, chars_per_token);
    if before <= target_tokens {
        return (0, 0);
    }

    // Build call_id -> compact tool hint map from assistant tool_calls.
    let mut call_hints: std::collections::HashMap<String, String> =
        std::collections::HashMap::new();
    for msg in messages.iter() {
        if let Some(tcs) = msg.get("tool_calls").and_then(|v| v.as_array()) {
            for tc in tcs {
                let id = tc.get("id").and_then(|v| v.as_str()).unwrap_or("");
                if !id.is_empty() {
                    if let Some(digest) = tool_call_digest(tc) {
                        call_hints.insert(id.to_string(), digest);
                    }
                }
            }
        }
    }

    let protected_start = messages.len().saturating_sub(protect_tail);
    let mut masked_count = 0usize;
    let mut current = before;

    for idx in 0..protected_start {
        if current <= target_tokens {
            break;
        }
        if messages[idx].get("role").and_then(|v| v.as_str()) != Some("tool") {
            continue;
        }
        let Some(content) = messages[idx]
            .get("content")
            .and_then(|v| v.as_str())
            .map(str::to_string)
        else {
            continue;
        };
        if content.starts_with("[Earlier tool output cleared") {
            continue;
        }
        let char_len = content.chars().count();
        if char_len <= MASK_THRESHOLD_CHARS {
            continue;
        }
        let call_id = messages[idx]
            .get("tool_call_id")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let hint = call_hints
            .get(call_id)
            .cloned()
            .unwrap_or_else(|| "tool".to_string());
        let spill_footer = content
            .rfind("\n[full output saved to ")
            .map(|pos| &content[pos..])
            .unwrap_or("");
        let placeholder = format!(
            "[Earlier tool output cleared ({char_len} chars) for {hint} — re-read if needed]{spill_footer}"
        );
        if placeholder.len() < content.len() {
            if let Some(obj) = messages[idx].as_object_mut() {
                obj.insert("content".to_string(), Value::String(placeholder));
            }
            masked_count += 1;
            current = estimate_messages_tokens_calibrated(messages, chars_per_token);
        }
    }

    (masked_count, before.saturating_sub(current))
}

/// Compute effective input token budget after reserving output token headroom.
pub fn effective_input_budget(
    context_window: usize,
    max_output_tokens: usize,
    ratio: f64,
) -> usize {
    let effective_ratio = ratio.clamp(0.25, 0.98);
    // Cap output reserve at 40% of context_window so small local windows stay usable.
    let reserved_output = max_output_tokens.min((context_window * 2) / 5);
    let available = context_window.saturating_sub(reserved_output);
    ((available as f64) * effective_ratio) as usize
}

/// Truncate the largest `tool` messages in-place so the transcript fits within
/// `target_tokens`. Returns the estimated number of tokens reclaimed.
pub fn shrink_oversized_tool_outputs(
    messages: &mut [Value],
    target_tokens: usize,
    chars_per_token: f64,
) -> usize {
    const MIN_TOOL_CHARS: usize = 320;
    let before = estimate_messages_tokens_calibrated(messages, chars_per_token);
    if before <= target_tokens {
        return 0;
    }

    let mut current = before;
    for cap in [2_400usize, 1_200, 640, MIN_TOOL_CHARS] {
        if current <= target_tokens {
            break;
        }
        // Shrink largest tool outputs first so we preserve as much context as possible.
        let mut tool_indices: Vec<(usize, usize)> = messages
            .iter()
            .enumerate()
            .filter_map(|(i, m)| {
                if m.get("role").and_then(|v| v.as_str()) != Some("tool") {
                    return None;
                }
                let len = m
                    .get("content")
                    .and_then(|v| v.as_str())
                    .map(|s| s.chars().count())?;
                (len > cap).then_some((i, len))
            })
            .collect();
        tool_indices.sort_by(|a, b| b.1.cmp(&a.1));

        for (idx, _) in tool_indices {
            if current <= target_tokens {
                break;
            }
            if let Some(content) = messages[idx]
                .get("content")
                .and_then(|v| v.as_str())
                .map(str::to_string)
            {
                let shrunk = slice_preserving_tail(&content, cap);
                if shrunk.len() < content.len() {
                    if let Some(obj) = messages[idx].as_object_mut() {
                        obj.insert("content".to_string(), Value::String(shrunk));
                    }
                    current = estimate_messages_tokens_calibrated(messages, chars_per_token);
                }
            }
        }
    }

    before.saturating_sub(current)
}

pub fn compaction_ratio() -> f64 {
    std::env::var("CHAMP_COMPACT_RATIO")
        .ok()
        .and_then(|s| s.parse::<f64>().ok())
        .filter(|&r| r > 0.2 && r <= 0.98)
        .unwrap_or(0.85)
}

pub fn needs_compaction_with_ratio(messages: &[Value], context_window: usize, ratio: f64) -> bool {
    needs_compaction_calibrated(messages, context_window, ratio, 4.0)
}

pub fn needs_compaction_calibrated(
    messages: &[Value],
    context_window: usize,
    ratio: f64,
    chars_per_token: f64,
) -> bool {
    needs_compaction_with_overhead(messages, 0, context_window, ratio, chars_per_token)
}

pub fn needs_compaction_with_overhead(
    messages: &[Value],
    tools_tokens: usize,
    context_window: usize,
    ratio: f64,
    chars_per_token: f64,
) -> bool {
    needs_compaction_with_reserve(
        messages,
        tools_tokens,
        context_window,
        0,
        ratio,
        chars_per_token,
    )
}

pub fn needs_compaction_with_reserve(
    messages: &[Value],
    tools_tokens: usize,
    context_window: usize,
    max_output_tokens: usize,
    ratio: f64,
    chars_per_token: f64,
) -> bool {
    let budget = effective_input_budget(context_window, max_output_tokens, ratio);
    let total =
        estimate_messages_tokens_calibrated(messages, chars_per_token).saturating_add(tools_tokens);
    if messages.len() <= MIN_KEEP_TAIL + 2 {
        return total > budget && messages.len() > 2;
    }
    total > budget
}

pub fn needs_compaction(messages: &[Value], context_window: usize) -> bool {
    needs_compaction_with_ratio(messages, context_window, compaction_ratio())
}

fn slice_preserving_tail(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        return text.to_string();
    }
    // Preserve tool-output spill pointers verbatim even under aggressive compaction.
    if let Some(pos) = text.rfind("\n[full output saved to ") {
        let footer = &text[pos..];
        let body = &text[..pos];
        let footer_chars = footer.chars().count();
        let body_budget = limit.saturating_sub(footer_chars).max(48);
        let head = slice_preserving_tail_raw(body, body_budget);
        return format!("{head}{footer}");
    }
    slice_preserving_tail_raw(text, limit)
}

fn slice_preserving_tail_raw(text: &str, limit: usize) -> String {
    let total = text.chars().count();
    if total <= limit {
        return text.to_string();
    }
    let tail_len = (limit * 3) / 10;
    let head_len = limit.saturating_sub(tail_len + 32);
    let head: String = text.chars().take(head_len).collect();
    let tail: String = text.chars().skip(total.saturating_sub(tail_len)).collect();
    let dropped = total.saturating_sub(limit);
    format!("{head} … [truncated {dropped} chars] … {tail}")
}

fn flatten_message(msg: &Value) -> String {
    let role = msg
        .get("role")
        .and_then(|v| v.as_str())
        .unwrap_or("unknown");
    let mut text = msg
        .get("content")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    if let Some(tcs) = msg.get("tool_calls").and_then(|v| v.as_array()) {
        let digests: Vec<String> = tcs.iter().filter_map(tool_call_digest).collect();
        if !digests.is_empty() {
            if !text.is_empty() {
                text.push(' ');
            }
            text.push_str(&format!("[tool calls: {}]", digests.join("; ")));
        }
    }
    if role == "tool" {
        text = format!("[tool result] {text}");
    }
    format!("{role}: {}", slice_preserving_tail(&text, TURN_SLICE_CHARS))
}

fn tool_call_digest(call: &Value) -> Option<String> {
    let function = call.get("function")?;
    let name = function.get("name")?.as_str()?;
    let raw_args = function.get("arguments");
    let args = match raw_args {
        Some(Value::String(s)) => serde_json::from_str::<Value>(s).unwrap_or(Value::Null),
        Some(value) => value.clone(),
        None => Value::Null,
    };
    let mut fields = Vec::new();
    for key in [
        "path",
        "command",
        "action",
        "target",
        "old_string",
        "new_string",
    ] {
        if let Some(value) = args.get(key).and_then(Value::as_str) {
            let safe = crate::security::scrub_secrets_unbounded(value);
            let limit = if key == "path" { 512 } else { 120 };
            let clipped: String = safe.chars().take(limit).collect();
            fields.push(format!("{key}={clipped}"));
        }
    }
    Some(if fields.is_empty() {
        name.to_string()
    } else {
        format!("{name} {}", fields.join(" "))
    })
}

pub fn build_summariser_prompt(dropped: &[Value], max_prompt_chars: usize) -> String {
    let header = format!(
        "{SUMMARISER_MARKER} into a structured engineering handoff with concise bullet sections:\n\
- **Objective**: user goal and current status\n\
- **Files & Symbols**: inspected or modified file paths and key symbols\n\
- **Decisions & Constraints**: architectural choices, invariants, and policies observed\n\
- **Errors & Dead Ends**: active failures or approaches already ruled out\n\
- **Next Steps**: exact pending actions to finish the task\n\n"
    );
    let mut lines = Vec::new();
    let mut used = header.len() + 64;
    let mut omitted = 0usize;
    for idx in (0..dropped.len()).rev() {
        let line = flatten_message(&dropped[idx]);
        if used + line.len() > max_prompt_chars {
            omitted = idx + 1;
            break;
        }
        used += line.len() + 1;
        lines.push(line);
    }
    lines.reverse();
    let mut out = header;
    if omitted > 0 {
        out.push_str(&format!("({omitted} earlier messages omitted)\n"));
    }
    out.push_str(&lines.join("\n"));
    out
}

const COMPACT_SUMMARY_PREFIX: &str = "Compacted conversation summary";

/// Choose a split index keeping recent messages starting on a `"user"` boundary
/// (or `"assistant"` boundary in long single-turn tool loops) so `"tool"` never
/// becomes orphaned without its preceding `"assistant"` tool_calls message.
/// When `force` is true (explicit `/compact`), short conversations (`<= 8` messages)
/// still compact cleanly down to the latest turn or summary.
fn safe_split_index(messages: &[Value], force: bool) -> usize {
    let start = messages
        .iter()
        .position(|m| m.get("role").and_then(|v| v.as_str()) != Some("system"))
        .unwrap_or(messages.len());
    let non_sys = messages.len().saturating_sub(start);
    let keep_tail = if force {
        if non_sys < 2 {
            return start;
        }
        if non_sys == 2 {
            return messages.len();
        }
        2
    } else {
        if non_sys <= MIN_KEEP_TAIL {
            return start;
        }
        MIN_KEEP_TAIL
    };
    let tail_target = messages.len() - keep_tail;
    let mut split = tail_target;
    while split > start && messages[split].get("role").and_then(|v| v.as_str()) != Some("user") {
        split -= 1;
    }
    if split > start
        && messages
            .get(split)
            .and_then(|m| m.get("role"))
            .and_then(|v| v.as_str())
            == Some("user")
    {
        return split;
    }
    let mut fwd = tail_target;
    while fwd < messages.len() && messages[fwd].get("role").and_then(|v| v.as_str()) != Some("user")
    {
        fwd += 1;
    }
    if fwd < messages.len() {
        return fwd;
    }
    // Single-turn tool-calling session: split on an assistant boundary strictly after `start`.
    let mut asst = tail_target;
    while asst > start && messages[asst].get("role").and_then(|v| v.as_str()) != Some("assistant") {
        asst -= 1;
    }
    if asst > start
        && messages
            .get(asst)
            .and_then(|m| m.get("role"))
            .and_then(|v| v.as_str())
            == Some("assistant")
    {
        return asst;
    }
    let mut fwd_asst = tail_target;
    while fwd_asst < messages.len()
        && messages[fwd_asst].get("role").and_then(|v| v.as_str()) != Some("assistant")
    {
        fwd_asst += 1;
    }
    if fwd_asst < messages.len() && fwd_asst > start {
        fwd_asst
    } else if force {
        messages.len()
    } else {
        start
    }
}

pub fn deterministic_fallback_summary(dropped: &[Value]) -> String {
    if dropped.is_empty() {
        return EMPTY_SUMMARY.to_string();
    }
    let mut items = Vec::new();
    for m in dropped.iter().rev().take(6).rev() {
        items.push(flatten_message(m));
    }
    format!(
        "Compacted {} earlier messages. Recent highlights: {}",
        dropped.len(),
        items.join(" | ")
    )
}

#[derive(Debug, Clone)]
pub struct CompactionReport {
    pub compacted: bool,
    pub dropped_count: usize,
    pub tokens_before: usize,
    pub tokens_after: usize,
    pub summary: String,
}

/// Compact `messages` in-place when called automatically or manually (`/compact`).
pub async fn compact_messages(
    ep: &LlmEndpoint,
    messages: &mut Vec<Value>,
    workspace: Option<&Path>,
    session_id: Option<&str>,
    force: bool,
) -> CompactionReport {
    compact_messages_with_options(
        ep,
        messages,
        workspace,
        session_id,
        force,
        compaction_ratio(),
        None,
    )
    .await
}

pub async fn compact_messages_with_options(
    ep: &LlmEndpoint,
    messages: &mut Vec<Value>,
    workspace: Option<&Path>,
    session_id: Option<&str>,
    force: bool,
    ratio: f64,
    abort: Option<&std::sync::atomic::AtomicBool>,
) -> CompactionReport {
    compact_messages_calibrated(
        ep, messages, workspace, session_id, force, ratio, 4.0, abort,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub async fn compact_messages_calibrated(
    ep: &LlmEndpoint,
    messages: &mut Vec<Value>,
    workspace: Option<&Path>,
    session_id: Option<&str>,
    force: bool,
    ratio: f64,
    chars_per_token: f64,
    abort: Option<&std::sync::atomic::AtomicBool>,
) -> CompactionReport {
    let tokens_before = estimate_messages_tokens_calibrated(messages, chars_per_token);
    if !force
        && !needs_compaction_calibrated(
            messages,
            ep.capabilities.context_window,
            ratio,
            chars_per_token,
        )
    {
        return CompactionReport {
            compacted: false,
            dropped_count: 0,
            tokens_before,
            tokens_after: tokens_before,
            summary: String::new(),
        };
    }

    // Also use forced splitting when a short transcript already blew past the budget.
    let force_split = force || messages.len() <= MIN_KEEP_TAIL + 2;
    let first_non_system = messages
        .iter()
        .position(|m| m.get("role").and_then(|v| v.as_str()) != Some("system"))
        .unwrap_or(messages.len());
    let split = safe_split_index(messages, force_split);
    if split <= first_non_system {
        return CompactionReport {
            compacted: false,
            dropped_count: 0,
            tokens_before,
            tokens_after: tokens_before,
            summary: String::new(),
        };
    }

    let prior_summaries: Vec<Value> = messages[..first_non_system]
        .iter()
        .filter(|m| {
            m.get("content")
                .and_then(|c| c.as_str())
                .is_some_and(|s| s.starts_with(COMPACT_SUMMARY_PREFIX))
        })
        .cloned()
        .collect();
    let mut dropped = prior_summaries;
    dropped.extend(messages[first_non_system..split].iter().cloned());
    let dropped_count = dropped.len();
    let prompt_budget =
        ((ep.capabilities.context_window as f64 * 0.2) as usize * 4).clamp(256, MAX_PROMPT_CHARS);
    let prompt = build_summariser_prompt(&dropped, prompt_budget);

    let summary = match llm::chat_stream(
        ep,
        &[json!({ "role": "user", "content": prompt })],
        &[],
        None,
        abort,
    )
    .await
    {
        Ok(resp) if !resp.content.trim().is_empty() => resp.content.trim().to_string(),
        _ => deterministic_fallback_summary(&dropped),
    };

    let leading_system_parts: Vec<String> = messages[..first_non_system]
        .iter()
        .filter(|m| {
            !m.get("content")
                .and_then(|c| c.as_str())
                .is_some_and(|s| s.starts_with(COMPACT_SUMMARY_PREFIX))
        })
        .filter_map(|m| m.get("content").and_then(|c| c.as_str()))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect();
    let mut next: Vec<Value> = Vec::new();
    if !leading_system_parts.is_empty() {
        next.push(json!({
            "role": "system",
            "content": leading_system_parts.join("\n\n")
        }));
    }
    // Emit compaction summary as a labeled user context message so model-generated
    // summaries are never elevated to system-prompt authority and outbound transcripts
    // keep exactly one canonical leading system message.
    let mut summary_content =
        format!("{COMPACT_SUMMARY_PREFIX} ({dropped_count} earlier messages): {summary}");
    if let Some(first_tail) = messages.get(split) {
        if first_tail.get("role").and_then(|v| v.as_str()) != Some("user") {
            let anchor = dropped
                .iter()
                .rev()
                .find(|m| {
                    m.get("role").and_then(|v| v.as_str()) == Some("user")
                        && !m
                            .get("content")
                            .and_then(|c| c.as_str())
                            .is_some_and(|s| s.starts_with(COMPACT_SUMMARY_PREFIX))
                })
                .and_then(|m| m.get("content").and_then(|v| v.as_str()))
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|s| {
                    let clean = s.strip_prefix("Continue task: ").unwrap_or(s);
                    format!("Continue task: {}", slice_preserving_tail(clean, 200))
                })
                .unwrap_or_else(|| {
                    "Continue the active task using the compacted summary above.".to_string()
                });
            summary_content.push_str("\n\n");
            summary_content.push_str(&anchor);
        }
    }
    next.push(json!({
        "role": "user",
        "content": summary_content
    }));
    next.extend(messages[split..].iter().cloned());
    *messages = next;

    if let (Some(ws), Some(sid)) = (workspace, session_id) {
        if crate::session::is_valid_session_id(sid) {
            let _ = crate::session_log::append_checkpoint(ws, sid, "compaction", &summary);
        }
    }

    let tokens_after = estimate_messages_tokens_calibrated(messages, chars_per_token);
    CompactionReport {
        compacted: true,
        dropped_count,
        tokens_before,
        tokens_after,
        summary,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::providers::{detect_capabilities, ProviderKind};

    #[test]
    fn summariser_prompt_preserves_bounded_tool_arguments_and_redacts_secrets() {
        let mut messages = Vec::new();
        for i in 0..30 {
            messages.push(json!({
                "role": "assistant",
                "content": null,
                "tool_calls": [{
                    "id": format!("edit-{i}"),
                    "type": "function",
                    "function": {
                        "name": "edit_file",
                        "arguments": json!({
                            "path": format!("src/module_{i}.rs"),
                            "command": "curl -H 'Authorization: Bearer abcdefghijklmnopqrstuvwxyz123456'",
                            "old_string": format!("fn before_{i}()"),
                            "new_string": format!("fn after_{i}()"),
                            "api_key": "sk-ant-abcdefghijk123456"
                        }).to_string()
                    }
                }]
            }));
        }
        let prompt = build_summariser_prompt(&messages, 8_000);
        for i in 0..30 {
            assert!(prompt.contains(&format!("src/module_{i}.rs")));
            assert!(prompt.contains(&format!("fn after_{i}()")));
        }
        assert!(prompt.contains("[REDACTED]"));
        assert!(!prompt.contains("sk-ant-abcdefghijk123456"));
        assert_eq!(messages[0]["role"], "assistant");
    }

    #[tokio::test]
    async fn compacts_long_history_preserving_system_and_tool_pairs() {
        let ep = LlmEndpoint {
            id: "test".into(),
            name: "test".into(),
            kind: ProviderKind::Ollama,
            base_url: "http://127.0.0.1:9".into(), // unreachable -> deterministic fallback
            model: "llama3.2".into(),
            api_key: None,
            capabilities: detect_capabilities(ProviderKind::Ollama, "llama3.2", None),
        };
        let mut msgs = vec![json!({"role": "system", "content": "sys"})];
        for i in 0..10 {
            msgs.push(
                json!({"role": "user", "content": format!("question {i} {}", "x".repeat(200))}),
            );
            msgs.push(json!({"role": "assistant", "content": format!("answer {i}")}));
        }
        // Append a tool call + result pair at the tail
        msgs.push(json!({
            "role": "assistant",
            "content": null,
            "tool_calls": [{"id": "c1", "type": "function", "function": {"name": "read_file", "arguments": "{}"}}]
        }));
        msgs.push(json!({"role": "tool", "tool_call_id": "c1", "content": "file body"}));

        let report = compact_messages(&ep, &mut msgs, None, None, true).await;
        assert!(report.compacted);
        assert!(report.dropped_count > 0);
        assert_eq!(msgs[0]["role"], "system");
        assert_eq!(msgs[1]["role"], "user");
        assert!(msgs[1]["content"]
            .as_str()
            .unwrap()
            .contains("Compacted conversation summary"));
        assert_eq!(
            msgs.iter()
                .filter(|m| m.get("role").and_then(|r| r.as_str()) == Some("system"))
                .count(),
            1
        );
        assert_eq!(msgs.last().unwrap()["role"], "tool");
    }

    #[tokio::test]
    async fn compaction_falls_back_cleanly_when_summary_is_aborted() {
        let ep = LlmEndpoint {
            id: "test".into(),
            name: "test".into(),
            kind: ProviderKind::Ollama,
            base_url: "http://127.0.0.1:9".into(),
            model: "llama3.2".into(),
            api_key: None,
            capabilities: detect_capabilities(ProviderKind::Ollama, "llama3.2", None),
        };
        let mut msgs = vec![json!({"role": "system", "content": "sys"})];
        for i in 0..8 {
            msgs.push(json!({"role": "user", "content": format!("turn {i} {}", "z".repeat(300))}));
            msgs.push(json!({"role": "assistant", "content": format!("reply {i}")}));
        }
        let abort = std::sync::atomic::AtomicBool::new(true);
        let report =
            compact_messages_with_options(&ep, &mut msgs, None, None, true, 0.85, Some(&abort))
                .await;
        assert!(report.compacted);
        assert!(report.summary.contains("Compacted"));
        assert_eq!(msgs[0]["content"], "sys");
    }

    #[tokio::test]
    async fn calibration_adapts_within_bounds_and_compacts_50_turn_session() {
        let mut cal = TokenCalibration::default();
        let sample = vec![json!({ "role": "user", "content": "a".repeat(500) })];
        // Dense tokenization (~2 chars/token -> ~250 prompt tokens for ~516 chars)
        cal.observe(&sample, 250);
        assert!(cal.chars_per_token >= 2.0 && cal.chars_per_token < 2.5);
        // Sparse tokenization clamped at 6.0
        for _ in 0..10 {
            cal.observe(&sample, 70);
        }
        assert!(cal.chars_per_token <= 6.0);

        let mut ep = LlmEndpoint {
            id: "test".into(),
            name: "test".into(),
            kind: ProviderKind::Ollama,
            base_url: "http://127.0.0.1:9".into(),
            model: "llama3.2".into(),
            api_key: None,
            capabilities: detect_capabilities(ProviderKind::Ollama, "llama3.2", None),
        };
        ep.capabilities.context_window = 4_000;
        let mut msgs = vec![json!({"role": "system", "content": "sys"})];
        for i in 0..50 {
            msgs.push(
                json!({"role": "user", "content": format!("step {i} {}", "code ".repeat(40))}),
            );
            msgs.push(json!({
                "role": "assistant",
                "content": null,
                "tool_calls": [{"id": format!("c_{i}"), "type": "function", "function": {"name": "read_file", "arguments": "{}"}}]
            }));
            msgs.push(json!({"role": "tool", "tool_call_id": format!("c_{i}"), "content": "ok\n".repeat(40)}));
        }
        let report =
            compact_messages_calibrated(&ep, &mut msgs, None, None, false, 0.85, 2.5, None).await;
        assert!(report.compacted);
        assert!(report.tokens_after < report.tokens_before);
        assert_eq!(msgs[0]["role"], "system");
        assert!(msgs.len() < 30);

        // Single-turn long tool-calling loop must also compact at an assistant boundary.
        let mut single_turn = vec![
            json!({"role": "system", "content": "sys"}),
            json!({"role": "user", "content": "fix everything"}),
        ];
        for i in 0..50 {
            single_turn.push(json!({
                "role": "assistant",
                "content": null,
                "tool_calls": [{"id": format!("st_{i}"), "type": "function", "function": {"name": "read_file", "arguments": "{}"}}]
            }));
            single_turn.push(json!({
                "role": "tool",
                "tool_call_id": format!("st_{i}"),
                "content": "data\n".repeat(80)
            }));
        }
        let st_report =
            compact_messages_calibrated(&ep, &mut single_turn, None, None, false, 0.85, 4.0, None)
                .await;
        assert!(st_report.compacted);
        assert_eq!(single_turn[0]["role"], "system");
        assert_eq!(single_turn[1]["role"], "user");
        assert!(single_turn[1]["content"]
            .as_str()
            .unwrap()
            .contains("Compacted conversation summary"));
        assert_eq!(single_turn[2]["role"], "assistant");
        assert_eq!(
            single_turn
                .iter()
                .filter(|m| m.get("role").and_then(|r| r.as_str()) == Some("system"))
                .count(),
            1
        );

        let anthropic_payload =
            crate::agent::llm::build_anthropic_request(&ep, &single_turn, &[], false);
        assert_eq!(anthropic_payload["messages"][0]["role"], "user");
        let gemini_payload = crate::agent::llm::build_gemini_request(&ep, &single_turn, &[]);
        assert_eq!(gemini_payload["contents"][0]["role"], "user");
    }

    #[tokio::test]
    async fn explicit_compact_summarizes_short_conversations() {
        let ep = LlmEndpoint {
            id: "test".into(),
            name: "test".into(),
            kind: ProviderKind::Ollama,
            base_url: "http://127.0.0.1:9".into(),
            model: "llama3.2".into(),
            api_key: None,
            capabilities: detect_capabilities(ProviderKind::Ollama, "llama3.2", None),
        };
        let mut short_5 = vec![
            json!({"role": "system", "content": "sys"}),
            json!({"role": "user", "content": "first question"}),
            json!({"role": "assistant", "content": "first answer"}),
            json!({"role": "user", "content": "second question"}),
            json!({"role": "assistant", "content": "second answer"}),
        ];
        let rep = compact_messages(&ep, &mut short_5, None, None, true).await;
        assert!(rep.compacted);
        assert_eq!(rep.dropped_count, 2);
        assert_eq!(short_5[0]["role"], "system");
        assert_eq!(short_5[1]["role"], "user");
        assert!(short_5[1]["content"]
            .as_str()
            .unwrap()
            .contains("Compacted conversation summary"));
        assert_eq!(short_5[2]["role"], "user");
        assert_eq!(short_5[2]["content"], "second question");
        assert_eq!(
            short_5
                .iter()
                .filter(|m| m.get("role").and_then(|r| r.as_str()) == Some("system"))
                .count(),
            1
        );

        let mut single_pair = vec![
            json!({"role": "system", "content": "sys"}),
            json!({"role": "user", "content": "hello"}),
            json!({"role": "assistant", "content": "world"}),
        ];
        let rep_one = compact_messages(&ep, &mut single_pair, None, None, true).await;
        assert!(rep_one.compacted);
        assert_eq!(rep_one.dropped_count, 2);
        assert_eq!(single_pair.len(), 2);
    }

    #[test]
    fn parses_context_overflow_errors_across_providers() {
        let llama = r#"LLM HTTP 400 Bad Request: {"error":{"code":400,"message":"request (18375 tokens) exceeds the available context size (16384 tokens), try increasing it","type":"exceed_context_size_error","n_prompt_tokens":18375,"n_ctx":16384}}"#;
        let info = parse_context_overflow(llama).expect("should parse llama.cpp overflow");
        assert_eq!(info.prompt_tokens, Some(18_375));
        assert_eq!(info.context_limit, Some(16_384));

        let openai = "LLM HTTP 400: This model's maximum context length is 32768 tokens. However, your messages resulted in 35120 tokens.";
        let info = parse_context_overflow(openai).expect("should parse openai overflow");
        assert_eq!(info.prompt_tokens, Some(35_120));
        assert_eq!(info.context_limit, Some(32_768));

        let anthropic = "LLM HTTP 400: prompt is too long: 210000 tokens > 200000 maximum";
        let info = parse_context_overflow(anthropic).expect("should parse anthropic overflow");
        assert_eq!(info.prompt_tokens, Some(210_000));
        assert_eq!(info.context_limit, Some(200_000));

        assert_eq!(
            parse_context_overflow("LLM HTTP 400: invalid parameter temperature"),
            None
        );
    }

    #[test]
    fn needs_compaction_accounts_for_tools_and_short_overflowing_transcripts() {
        let short_msgs = vec![
            json!({"role": "system", "content": "sys"}),
            json!({"role": "user", "content": "a".repeat(20_000)}),
            json!({"role": "assistant", "content": "ok"}),
        ];
        // Short transcript (3 msgs) still triggers compaction when over budget.
        assert!(needs_compaction_with_overhead(
            &short_msgs,
            0,
            4_096,
            0.85,
            4.0
        ));

        let medium_msgs = vec![
            json!({"role": "system", "content": "sys"}),
            json!({"role": "user", "content": "b".repeat(8_000)}),
            json!({"role": "assistant", "content": "ok"}),
        ];
        // Fits on its own (~2k tokens < 3.4k), overflows once 2k tool schema tokens are added.
        assert!(!needs_compaction_with_overhead(
            &medium_msgs,
            0,
            4_096,
            0.85,
            4.0
        ));
        assert!(needs_compaction_with_overhead(
            &medium_msgs,
            2_000,
            4_096,
            0.85,
            4.0
        ));
    }

    #[test]
    fn shrink_oversized_tool_outputs_trims_largest_first() {
        let mut msgs = vec![
            json!({"role": "system", "content": "sys"}),
            json!({"role": "user", "content": "inspect"}),
            json!({"role": "tool", "tool_call_id": "1", "content": "small output"}),
            json!({"role": "tool", "tool_call_id": "2", "content": "x".repeat(20_000)}),
        ];
        let saved = shrink_oversized_tool_outputs(&mut msgs, 1_000, 4.0);
        assert!(saved > 0);
        assert_eq!(msgs[2]["content"], "small output");
        assert!(msgs[3]["content"].as_str().unwrap().len() < 3_000);
        assert!(msgs[3]["content"].as_str().unwrap().contains("truncated"));
    }

    #[test]
    fn slice_preserving_tail_keeps_spill_pointer_intact_at_min_cap() {
        let spill = "\n[full output saved to .champ/tool-outputs/read_file-abc123.log — use read_file with start_line/end_line to inspect]";
        let body = "line of output\n".repeat(400);
        let full = format!("{body}{spill}");
        let compacted = slice_preserving_tail(&full, 320);
        assert!(
            compacted.ends_with(spill),
            "expected spill pointer preserved verbatim, got: {compacted}"
        );
    }

    #[test]
    fn stage1_observation_masking_preserves_spill_pointers_and_recent_tail() {
        let spill = "\n[full output saved to .champ/tool-outputs/read_file-1.log]";
        let old_big = format!("{}{spill}", "line of code\n".repeat(120));
        let recent_big = "recent tool output\n".repeat(120);
        let mut msgs = vec![
            json!({"role": "system", "content": "sys"}),
            json!({"role": "user", "content": "inspect"}),
            json!({
                "role": "assistant",
                "content": "",
                "tool_calls": [{"id": "c1", "function": {"name": "read_file", "arguments": "{\"path\":\"src/lib.rs\"}"}}]
            }),
            json!({"role": "tool", "tool_call_id": "c1", "content": old_big}),
            json!({"role": "assistant", "content": "noted"}),
            json!({"role": "user", "content": "next"}),
            json!({"role": "tool", "tool_call_id": "c2", "content": recent_big.clone()}),
        ];
        let (masked, reclaimed) = mask_old_tool_observations(&mut msgs, 900, 4.0, 3);
        assert_eq!(masked, 1);
        assert!(reclaimed > 200);
        let masked_text = msgs[3]["content"].as_str().unwrap();
        assert!(masked_text.starts_with("[Earlier tool output cleared"));
        assert!(masked_text.contains("src/lib.rs"));
        assert!(masked_text.ends_with(spill));
        // Protected tail untouched
        assert_eq!(msgs[6]["content"].as_str().unwrap(), recent_big);
    }

    #[test]
    fn parse_context_overflow_handles_gemini_and_output_reserve() {
        let info = parse_context_overflow(
            "INVALID_ARGUMENT: The input token count (1050000) exceeds the maximum number of tokens allowed (1048576).",
        )
        .expect("should detect Gemini overflow");
        assert_eq!(info.prompt_tokens, Some(1_050_000));
        assert_eq!(info.context_limit, Some(1_048_576));

        let without_reserve = effective_input_budget(16_384, 0, 0.85);
        let with_reserve = effective_input_budget(16_384, 4_096, 0.85);
        assert!(with_reserve < without_reserve);
    }
}
