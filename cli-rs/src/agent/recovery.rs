//! Interrupted-turn recovery, tool-call deduplication, and argument schema validation.
//!
//! Ensures that resuming a session after an unexpected crash, SIGKILL, or cancelled
//! batch never leaves dangling `assistant.tool_calls` without matching `tool` responses,
//! which would otherwise trigger HTTP 400 errors from Anthropic/OpenAI/Gemini APIs.

use std::collections::HashSet;

use serde_json::{json, Value};

/// Summary of repairs performed while sanitizing a resumed conversation history.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct RecoveryReport {
    pub synthesized_tool_results: usize,
    pub repaired_call_ids: Vec<String>,
}

/// Scan `messages` for any assistant turn containing `tool_calls` whose `id` is not
/// followed by a corresponding `role: "tool"` message before the next non-tool turn,
/// and insert explicit interrupted-tool recovery messages immediately after the assistant turn.
pub fn repair_interrupted_tool_calls(messages: &mut Vec<Value>) -> RecoveryReport {
    let mut report = RecoveryReport::default();
    let mut repaired: Vec<Value> = Vec::with_capacity(messages.len());
    let mut idx = 0usize;

    while idx < messages.len() {
        let msg = messages[idx].clone();
        let is_assistant = msg.get("role").and_then(|v| v.as_str()) == Some("assistant");
        let call_ids = if is_assistant {
            extract_tool_call_ids(&msg)
        } else {
            Vec::new()
        };

        repaired.push(msg);
        idx += 1;

        if call_ids.is_empty() {
            continue;
        }

        // Collect all immediately following `role: "tool"` responses for this assistant turn.
        let mut seen_ids: HashSet<String> = HashSet::new();
        while idx < messages.len()
            && messages[idx].get("role").and_then(|v| v.as_str()) == Some("tool")
        {
            if let Some(cid) = messages[idx].get("tool_call_id").and_then(|v| v.as_str()) {
                seen_ids.insert(cid.to_string());
            }
            repaired.push(messages[idx].clone());
            idx += 1;
        }

        // Synthesize explicit recovery responses for any missing call IDs.
        for cid in call_ids {
            if !seen_ids.contains(&cid) {
                repaired.push(json!({
                    "role": "tool",
                    "tool_call_id": cid,
                    "content": "error: previous turn was interrupted before this tool call completed; verify workspace state before retrying."
                }));
                report.synthesized_tool_results += 1;
                report.repaired_call_ids.push(cid);
            }
        }
    }

    *messages = repaired;
    report
}

/// Validate a tool call's parsed JSON arguments against its declared OpenAI-style
/// function parameter schema (`required` fields, top-level `object` type, and
/// primitive property types when declared).
pub fn validate_tool_args(
    tool_name: &str,
    args: &Value,
    tool_spec: Option<&Value>,
) -> Result<(), String> {
    if !args.is_object() {
        return Err(format!(
            "invalid arguments for tool '{tool_name}': expected JSON object"
        ));
    }
    let Some(spec) = tool_spec else {
        return Ok(());
    };
    let Some(params) = spec.get("function").and_then(|f| f.get("parameters")) else {
        return Ok(());
    };
    let obj = args.as_object().expect("checked is_object");
    if let Some(required) = params.get("required").and_then(|r| r.as_array()) {
        let mut missing: Vec<&str> = Vec::new();
        for req in required {
            if let Some(field) = req.as_str() {
                if !obj.contains_key(field) || obj.get(field).is_some_and(|v| v.is_null()) {
                    missing.push(field);
                }
            }
        }
        if !missing.is_empty() {
            return Err(format!(
                "invalid arguments for tool '{tool_name}': missing required parameter(s): {}",
                missing.join(", ")
            ));
        }
    }
    if let Some(props) = params.get("properties").and_then(|p| p.as_object()) {
        for (key, val) in obj {
            if val.is_null() {
                continue;
            }
            let Some(prop_schema) = props.get(key) else {
                continue;
            };
            let Some(expected_type) = prop_schema.get("type").and_then(|t| t.as_str()) else {
                continue;
            };
            let type_ok = match expected_type {
                "string" => val.is_string(),
                "integer" => val.is_i64() || val.is_u64(),
                "number" => val.is_number(),
                "boolean" => val.is_boolean(),
                "array" => val.is_array(),
                "object" => val.is_object(),
                _ => true,
            };
            if !type_ok {
                return Err(format!(
                    "invalid arguments for tool '{tool_name}': parameter '{key}' expected {expected_type}"
                ));
            }
        }
    }
    Ok(())
}

/// Deduplicates tool calls by `call_id` within a turn/session so retried batches
/// never re-execute an already-committed tool invocation.
#[derive(Debug, Default)]
pub struct CallDeduplicator {
    executed_ids: HashSet<String>,
}

impl CallDeduplicator {
    pub fn from_messages(messages: &[Value]) -> Self {
        let mut executed_ids = HashSet::new();
        for msg in messages {
            if msg.get("role").and_then(|v| v.as_str()) == Some("tool") {
                if let Some(cid) = msg.get("tool_call_id").and_then(|v| v.as_str()) {
                    if !cid.is_empty() {
                        executed_ids.insert(cid.to_string());
                    }
                }
            }
        }
        Self { executed_ids }
    }

    /// Returns `true` if `call_id` has not been executed yet and marks it as seen.
    pub fn mark_if_new(&mut self, call_id: &str) -> bool {
        if call_id.is_empty() {
            return true;
        }
        self.executed_ids.insert(call_id.to_string())
    }

    pub fn already_executed(&self, call_id: &str) -> bool {
        !call_id.is_empty() && self.executed_ids.contains(call_id)
    }
}

/// Summary of transcript normalization repairs performed on a message history.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct TranscriptNormalizationReport {
    pub merged_leading_system_messages: usize,
    pub demoted_mid_conversation_system_messages: usize,
}

impl TranscriptNormalizationReport {
    pub fn modified(&self) -> bool {
        self.merged_leading_system_messages > 0 || self.demoted_mid_conversation_system_messages > 0
    }
}

/// Normalize a conversation transcript so that:
/// 1. All contiguous leading `role: "system"` messages are merged into at most one
///    canonical `role: "system"` message at index 0.
/// 2. Any `role: "system"` message appearing after the first non-system message is
///    demoted in-place to a labeled `role: "user"` runtime notice rather than being
///    elevated to system-prompt authority.
pub fn normalize_transcript_messages(
    messages: &[Value],
) -> (Vec<Value>, TranscriptNormalizationReport) {
    let mut report = TranscriptNormalizationReport::default();
    let mut leading_system_parts: Vec<String> = Vec::new();
    let mut leading_system_count = 0usize;
    let mut idx = 0usize;

    while idx < messages.len()
        && messages[idx].get("role").and_then(|v| v.as_str()) == Some("system")
    {
        leading_system_count += 1;
        if let Some(text) = messages[idx].get("content").and_then(|v| v.as_str()) {
            let trimmed = text.trim();
            if !trimmed.is_empty() {
                leading_system_parts.push(trimmed.to_string());
            }
        }
        idx += 1;
    }

    if leading_system_count > 1 {
        report.merged_leading_system_messages = leading_system_count - 1;
    }

    let mut out = Vec::with_capacity(messages.len());
    if !leading_system_parts.is_empty() {
        out.push(json!({
            "role": "system",
            "content": leading_system_parts.join("\n\n")
        }));
    }

    for msg in &messages[idx..] {
        if msg.get("role").and_then(|v| v.as_str()) == Some("system") {
            report.demoted_mid_conversation_system_messages += 1;
            let raw = msg
                .get("content")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim();
            if raw.is_empty() {
                continue;
            }
            let content = if raw.starts_with("[Runtime notice]") {
                raw.to_string()
            } else {
                format!("[Runtime notice] {raw}")
            };
            out.push(json!({
                "role": "user",
                "content": content
            }));
        } else {
            out.push(msg.clone());
        }
    }

    (out, report)
}

/// Normalize `messages` in place and return a report of any repairs performed.
pub fn normalize_transcript_messages_in_place(
    messages: &mut Vec<Value>,
) -> TranscriptNormalizationReport {
    let (normalized, report) = normalize_transcript_messages(messages);
    if report.modified() {
        *messages = normalized;
    }
    report
}

fn extract_tool_call_ids(assistant_msg: &Value) -> Vec<String> {
    assistant_msg
        .get("tool_calls")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|c| c.get("id").and_then(|id| id.as_str()).map(str::to_string))
                .filter(|id| !id.is_empty())
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repairs_dangling_tool_calls_without_touching_completed_ones() {
        let mut msgs = vec![
            json!({"role": "user", "content": "fix bug"}),
            json!({
                "role": "assistant",
                "content": null,
                "tool_calls": [
                    {"id": "call_1", "type": "function", "function": {"name": "read_file", "arguments": "{}"}},
                    {"id": "call_2", "type": "function", "function": {"name": "run_command", "arguments": "{}"}}
                ]
            }),
            json!({"role": "tool", "tool_call_id": "call_1", "content": "ok"}),
            json!({"role": "user", "content": "continue"}),
        ];

        let report = repair_interrupted_tool_calls(&mut msgs);
        assert_eq!(report.synthesized_tool_results, 1);
        assert_eq!(report.repaired_call_ids, vec!["call_2"]);
        assert_eq!(msgs.len(), 5);
        assert_eq!(msgs[3]["role"], "tool");
        assert_eq!(msgs[3]["tool_call_id"], "call_2");
        assert_eq!(msgs[4]["role"], "user");
    }

    #[test]
    fn validates_required_tool_parameters() {
        let spec = json!({
            "type": "function",
            "function": {
                "name": "read_file",
                "parameters": {
                    "type": "object",
                    "required": ["path"]
                }
            }
        });
        assert!(validate_tool_args("read_file", &json!({"path": "a.rs"}), Some(&spec)).is_ok());
        let err = validate_tool_args("read_file", &json!({}), Some(&spec)).unwrap_err();
        assert!(err.contains("missing required parameter(s): path"));
        let err_non_obj = validate_tool_args("read_file", &json!("raw"), Some(&spec)).unwrap_err();
        assert!(err_non_obj.contains("expected JSON object"));
    }

    #[test]
    fn deduplicator_seeds_from_existing_tool_results() {
        let msgs = vec![json!({"role": "tool", "tool_call_id": "c1", "content": "done"})];
        let mut dedup = CallDeduplicator::from_messages(&msgs);
        assert!(dedup.already_executed("c1"));
        assert!(!dedup.mark_if_new("c1"));
        assert!(dedup.mark_if_new("c2"));
        assert!(!dedup.mark_if_new("c2"));
    }

    #[test]
    fn validates_declared_property_types() {
        let spec = json!({
            "type": "function",
            "function": {
                "name": "lsp_hover",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": { "type": "string" },
                        "line": { "type": "integer" },
                        "includeDeclaration": { "type": "boolean" }
                    },
                    "required": ["path", "line"]
                }
            }
        });
        assert!(validate_tool_args(
            "lsp_hover",
            &json!({"path": "a.rs", "line": 3, "includeDeclaration": true}),
            Some(&spec)
        )
        .is_ok());
        let err = validate_tool_args(
            "lsp_hover",
            &json!({"path": "a.rs", "line": "three"}),
            Some(&spec),
        )
        .unwrap_err();
        assert!(err.contains("parameter 'line' expected integer"));
    }

    #[test]
    fn normalizes_leading_system_messages_and_demotes_mid_conversation_system_messages() {
        let msgs = vec![
            json!({"role": "system", "content": "base instructions"}),
            json!({"role": "system", "content": "Active skill /sec:\nCheck IAM"}),
            json!({"role": "user", "content": "scan repo"}),
            json!({
                "role": "assistant",
                "content": null,
                "tool_calls": [{"id": "c1", "type": "function", "function": {"name": "read_file", "arguments": "{\"path\":\"main.tf\"}"}}]
            }),
            json!({"role": "tool", "tool_call_id": "c1", "content": "resource \"aws_s3_bucket\" {}"}),
            json!({"role": "system", "content": "Loop guard triggered: 16 consecutive read-only tool calls."}),
            json!({"role": "user", "content": "hi"}),
        ];

        let (normalized, report) = normalize_transcript_messages(&msgs);
        assert_eq!(report.merged_leading_system_messages, 1);
        assert_eq!(report.demoted_mid_conversation_system_messages, 1);

        // Exactly one system message, at index 0.
        let system_indices: Vec<usize> = normalized
            .iter()
            .enumerate()
            .filter(|(_, m)| m.get("role").and_then(|r| r.as_str()) == Some("system"))
            .map(|(i, _)| i)
            .collect();
        assert_eq!(system_indices, vec![0]);

        let sys_text = normalized[0]["content"].as_str().unwrap();
        assert!(sys_text.contains("base instructions"));
        assert!(sys_text.contains("Active skill /sec"));
        // Mid-conversation notice must NOT be promoted into index 0 system prompt.
        assert!(!sys_text.contains("Loop guard triggered"));

        // Demoted in-place right after tool result as a labeled user notice.
        assert_eq!(normalized[4]["role"], "user");
        assert!(normalized[4]["content"]
            .as_str()
            .unwrap()
            .starts_with("[Runtime notice] Loop guard triggered"));
        assert_eq!(normalized[5]["role"], "user");
        assert_eq!(normalized[5]["content"], "hi");
    }
}
