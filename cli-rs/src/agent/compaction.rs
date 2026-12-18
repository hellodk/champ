//! Context window budgeting, automatic/manual compaction, and checkpoint persistence.

use std::path::Path;

use serde_json::{json, Value};

use super::llm::{self, LlmEndpoint};

pub const SUMMARISER_MARKER: &str = "Summarize this conversation";
pub const EMPTY_SUMMARY: &str = "Earlier conversation context not available.";
const TURN_SLICE_CHARS: usize = 300;
const MAX_PROMPT_CHARS: usize = 8_000;
const MIN_KEEP_TAIL: usize = 6;

pub fn estimate_message_tokens(msg: &Value) -> usize {
    let mut chars = 16usize;
    if let Some(s) = msg.get("content").and_then(|v| v.as_str()) {
        chars += s.len();
    } else if let Some(arr) = msg.get("content").and_then(|v| v.as_array()) {
        chars += Value::Array(arr.clone()).to_string().len();
    }
    if let Some(tcs) = msg.get("tool_calls").and_then(|v| v.as_array()) {
        chars += Value::Array(tcs.clone()).to_string().len();
    }
    (chars / 4).max(1)
}

pub fn estimate_messages_tokens(messages: &[Value]) -> usize {
    messages.iter().map(estimate_message_tokens).sum()
}

pub fn compaction_ratio() -> f64 {
    std::env::var("CHAMP_COMPACT_RATIO")
        .ok()
        .and_then(|s| s.parse::<f64>().ok())
        .filter(|&r| r > 0.2 && r <= 0.98)
        .unwrap_or(0.85)
}

pub fn needs_compaction_with_ratio(
    messages: &[Value],
    context_window: usize,
    ratio: f64,
) -> bool {
    if messages.len() <= MIN_KEEP_TAIL + 2 {
        return false;
    }
    let effective_ratio = ratio.clamp(0.25, 0.98);
    let budget = ((context_window as f64) * effective_ratio) as usize;
    estimate_messages_tokens(messages) > budget
}

pub fn needs_compaction(messages: &[Value], context_window: usize) -> bool {
    needs_compaction_with_ratio(messages, context_window, compaction_ratio())
}

fn slice_preserving_tail(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        return text.to_string();
    }
    let tail_len = (limit * 3) / 10;
    let head_len = limit.saturating_sub(tail_len + 32);
    let head: String = text.chars().take(head_len).collect();
    let total = text.chars().count();
    let tail: String = text.chars().skip(total.saturating_sub(tail_len)).collect();
    let dropped = total.saturating_sub(limit);
    format!("{head} … [truncated {dropped} chars] … {tail}")
}

fn flatten_message(msg: &Value) -> String {
    let role = msg.get("role").and_then(|v| v.as_str()).unwrap_or("unknown");
    let mut text = msg
        .get("content")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    if let Some(tcs) = msg.get("tool_calls").and_then(|v| v.as_array()) {
        let names: Vec<&str> = tcs
            .iter()
            .filter_map(|tc| tc.get("function")?.get("name")?.as_str())
            .collect();
        if !names.is_empty() {
            if !text.is_empty() {
                text.push(' ');
            }
            text.push_str(&format!("[tools: {}]", names.join(", ")));
        }
    }
    format!("{role}: {}", slice_preserving_tail(&text, TURN_SLICE_CHARS))
}

pub fn build_summariser_prompt(dropped: &[Value], max_prompt_chars: usize) -> String {
    let header = format!(
        "{SUMMARISER_MARKER} in 3 concise sentences, preserving key files, decisions, and pending tasks:\n\n"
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
/// so neither `"tool"` nor `"assistant"` ever becomes the first non-system message.
fn safe_split_index(messages: &[Value]) -> usize {
    let start = messages
        .iter()
        .position(|m| m.get("role").and_then(|v| v.as_str()) != Some("system"))
        .unwrap_or(messages.len());
    if messages.len() <= start + MIN_KEEP_TAIL {
        return start;
    }
    let mut split = messages.len() - MIN_KEEP_TAIL;
    while split > start && messages[split].get("role").and_then(|v| v.as_str()) != Some("user") {
        split -= 1;
    }
    if messages.get(split).and_then(|m| m.get("role")).and_then(|v| v.as_str()) != Some("user") {
        let mut fwd = messages.len() - MIN_KEEP_TAIL;
        while fwd < messages.len()
            && messages[fwd].get("role").and_then(|v| v.as_str()) != Some("user")
        {
            fwd += 1;
        }
        return if fwd < messages.len() { fwd } else { start };
    }
    split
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
    let tokens_before = estimate_messages_tokens(messages);
    if !force && !needs_compaction_with_ratio(messages, ep.capabilities.context_window, ratio) {
        return CompactionReport {
            compacted: false,
            dropped_count: 0,
            tokens_before,
            tokens_after: tokens_before,
            summary: String::new(),
        };
    }

    let first_non_system = messages
        .iter()
        .position(|m| m.get("role").and_then(|v| v.as_str()) != Some("system"))
        .unwrap_or(messages.len());
    let split = safe_split_index(messages);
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

    let mut next: Vec<Value> = messages[..first_non_system]
        .iter()
        .filter(|m| {
            !m.get("content")
                .and_then(|c| c.as_str())
                .is_some_and(|s| s.starts_with(COMPACT_SUMMARY_PREFIX))
        })
        .cloned()
        .collect();
    next.push(json!({
        "role": "system",
        "content": format!("{COMPACT_SUMMARY_PREFIX} ({dropped_count} earlier messages): {summary}")
    }));
    next.extend(messages[split..].iter().cloned());
    *messages = next;

    if let (Some(ws), Some(sid)) = (workspace, session_id) {
        if crate::session::is_valid_session_id(sid) {
            let _ = crate::session_log::append_checkpoint(ws, sid, "compaction", &summary);
        }
    }

    let tokens_after = estimate_messages_tokens(messages);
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
            msgs.push(json!({"role": "user", "content": format!("question {i} {}", "x".repeat(200))}));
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
        assert_eq!(msgs[1]["role"], "system");
        assert!(msgs[1]["content"].as_str().unwrap().contains("Compacted conversation summary"));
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
}
