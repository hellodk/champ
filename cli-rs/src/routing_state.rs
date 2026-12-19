//! Last routing decision snapshot for CLI/TUI transparency.

use std::sync::Mutex;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct RoutingSnapshot {
    pub task_type: String,
    pub endpoint_id: String,
    pub provider: String,
    pub model: String,
    pub reason: String,
    pub at_secs: u64,
}

static LAST: Mutex<Option<RoutingSnapshot>> = Mutex::new(None);

pub fn record_coding_turn(endpoint_id: &str, provider: &str, model: &str, detail: &str) {
    let snap = RoutingSnapshot {
        task_type: "coding".into(),
        endpoint_id: endpoint_id.to_string(),
        provider: provider.to_string(),
        model: model.to_string(),
        reason: if detail.is_empty() {
            "active endpoint for agent turn".into()
        } else {
            detail.to_string()
        },
        at_secs: now_secs(),
    };
    if let Ok(mut g) = LAST.lock() {
        *g = Some(snap);
    }
}

pub fn last_snapshot() -> Option<RoutingSnapshot> {
    LAST.lock().ok().and_then(|g| g.clone())
}

pub fn explain_text() -> String {
    match last_snapshot() {
        Some(s) => format!(
            "Last routing decision\n\
             task: {}\n\
             endpoint: {}\n\
             provider/model: {}/{}\n\
             reason: {}\n\
             recorded: {} (unix)\n",
            s.task_type, s.endpoint_id, s.provider, s.model, s.reason, s.at_secs
        ),
        None => "No routing decision recorded yet in this process. Run an agent turn first.\n"
            .into(),
    }
}

fn now_secs() -> u64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_and_explains() {
        record_coding_turn("ep1", "ollama", "qwen", "manual pick");
        let text = explain_text();
        assert!(text.contains("ep1"));
        assert!(text.contains("qwen"));
    }
}