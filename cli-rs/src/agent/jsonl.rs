//! JSONL agent event protocol (matches `src/cli/jsonl-events.ts`).

use crate::agent::llm::TokenUsage;
use serde_json::{json, Value};
use std::io::{self, Write};

pub const JSONL_PROTOCOL_VERSION: u32 = 1;

pub struct JsonlEventSink {
    started: bool,
}

impl JsonlEventSink {
    pub fn new() -> Self {
        Self { started: false }
    }

    fn emit(&self, input: Value) -> io::Result<()> {
        let mut event = input;
        if let Some(obj) = event.as_object_mut() {
            obj.insert("v".into(), json!(JSONL_PROTOCOL_VERSION));
            obj.insert("at".into(), json!(iso_timestamp()));
        }
        let mut stdout = io::stdout().lock();
        writeln!(stdout, "{}", event)?;
        Ok(())
    }

    pub fn start_session(
        &mut self,
        workspace: &str,
        session_id: Option<&str>,
        model: Option<&str>,
        mode: &str,
    ) -> io::Result<()> {
        if self.started {
            return Ok(());
        }
        self.started = true;
        self.emit(json!({
            "type": "session.started",
            "workspace": workspace,
            "sessionId": session_id,
            "model": model,
            "mode": mode,
        }))
    }

    pub fn message_delta(&self, text: &str) -> io::Result<()> {
        self.emit(json!({ "type": "message.delta", "text": text }))
    }

    pub fn message_completed(&self, text: &str, status: &str) -> io::Result<()> {
        self.message_completed_with_usage(text, status, None)
    }

    pub fn message_completed_with_usage(
        &self,
        text: &str,
        status: &str,
        usage: Option<&TokenUsage>,
    ) -> io::Result<()> {
        self.emit(build_message_completed_event(text, status, usage))
    }

    pub fn tool_started(&self, id: &str, name: &str, arguments: &Value) -> io::Result<()> {
        self.emit(json!({
            "type": "tool.started",
            "id": id,
            "name": name,
            "arguments": arguments,
        }))
    }

    pub fn tool_output(&self, id: &str, name: &str, chunk: &str) -> io::Result<()> {
        self.emit(json!({
            "type": "tool.output",
            "id": id,
            "name": name,
            "chunk": chunk,
        }))
    }

    pub fn tool_completed(&self, id: &str, name: &str, output: &str) -> io::Result<()> {
        self.emit(json!({
            "type": "tool.completed",
            "id": id,
            "name": name,
            "output": output,
        }))
    }

    pub fn tool_failed(&self, id: &str, name: &str, output: &str) -> io::Result<()> {
        self.emit(json!({
            "type": "tool.failed",
            "id": id,
            "name": name,
            "output": output,
        }))
    }

    pub fn approval_required(&self, description: &str) -> io::Result<()> {
        self.emit(json!({
            "type": "approval.required",
            "description": description,
        }))
    }

    pub fn error(&self, message: &str) -> io::Result<()> {
        self.emit(json!({ "type": "error", "message": message }))
    }

    pub fn session_completed(&self, status: &str) -> io::Result<()> {
        self.session_completed_with_usage(status, None)
    }

    pub fn session_completed_with_usage(
        &self,
        status: &str,
        usage: Option<&TokenUsage>,
    ) -> io::Result<()> {
        self.emit(build_session_completed_event(status, usage))
    }
}

fn usage_to_json(usage: &TokenUsage) -> Value {
    json!({
        "promptTokens": usage.prompt_tokens,
        "completionTokens": usage.completion_tokens,
        "totalTokens": usage.total_tokens,
        "cacheReadTokens": usage.cache_read_tokens,
        "cacheCreationTokens": usage.cache_creation_tokens,
        "estimatedCostUsd": usage.estimated_cost_usd,
    })
}

fn build_message_completed_event(text: &str, status: &str, usage: Option<&TokenUsage>) -> Value {
    let mut ev = json!({
        "type": "message.completed",
        "text": text,
        "status": status,
    });
    if let (Some(u), Some(obj)) = (usage, ev.as_object_mut()) {
        obj.insert("usage".into(), usage_to_json(u));
    }
    ev
}

fn build_session_completed_event(status: &str, usage: Option<&TokenUsage>) -> Value {
    let mut ev = json!({ "type": "session.completed", "status": status });
    if let (Some(u), Some(obj)) = (usage, ev.as_object_mut()) {
        obj.insert("usage".into(), usage_to_json(u));
    }
    ev
}

impl Default for JsonlEventSink {
    fn default() -> Self {
        Self::new()
    }
}

fn iso_timestamp() -> String {
    crate::time_util::now_rfc3339_utc()
}

pub use crate::time_util::civil_from_days;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protocol_version_constant() {
        assert_eq!(JSONL_PROTOCOL_VERSION, 1);
    }

    #[test]
    fn message_and_session_completed_include_usage_when_present() {
        let usage = TokenUsage {
            prompt_tokens: 120,
            completion_tokens: 30,
            total_tokens: 150,
            cache_read_tokens: 20,
            cache_creation_tokens: 10,
            estimated_cost_usd: 0.0042,
        };
        let msg = build_message_completed_event("hello", "completed", Some(&usage));
        assert_eq!(msg["usage"]["promptTokens"], 120);
        assert_eq!(msg["usage"]["completionTokens"], 30);
        assert_eq!(msg["usage"]["totalTokens"], 150);
        assert_eq!(msg["usage"]["cacheReadTokens"], 20);
        assert_eq!(msg["usage"]["cacheCreationTokens"], 10);
        assert!(msg["usage"]["estimatedCostUsd"].as_f64().unwrap() > 0.0);

        let msg_no_usage = build_message_completed_event("hello", "completed", None);
        assert!(msg_no_usage.get("usage").is_none());

        let sess = build_session_completed_event("completed", Some(&usage));
        assert_eq!(sess["usage"]["totalTokens"], 150);
    }
}
