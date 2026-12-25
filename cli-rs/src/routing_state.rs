//! Last routing decision snapshot for CLI/TUI transparency.

use std::fs;
use std::path::PathBuf;
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use crate::config_cmd::champ_home;

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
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

pub fn routing_state_path() -> PathBuf {
    if let Ok(p) = std::env::var("CHAMP_ROUTING_STATE_FILE") {
        let t = p.trim();
        if !t.is_empty() {
            return PathBuf::from(t);
        }
    }
    champ_home().join(".champ").join("routing-last.json")
}

pub fn record_routing_decision(
    task_type: &str,
    endpoint_id: &str,
    provider: &str,
    model: &str,
    detail: &str,
) {
    let snap = RoutingSnapshot {
        task_type: task_type.to_string(),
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
        *g = Some(snap.clone());
    }
    if let Ok(json) = serde_json::to_string_pretty(&snap) {
        let path = routing_state_path();
        let _ = crate::security::write_atomic_secure(&path, format!("{json}\n").as_bytes(), false);
    }
}

pub fn record_coding_turn(endpoint_id: &str, provider: &str, model: &str, detail: &str) {
    record_routing_decision("coding", endpoint_id, provider, model, detail);
}

pub fn last_snapshot() -> Option<RoutingSnapshot> {
    let path = routing_state_path();
    if let Ok(raw) = fs::read_to_string(&path) {
        if let Ok(snap) = serde_json::from_str::<RoutingSnapshot>(&raw) {
            return Some(snap);
        }
    }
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
        None => "No routing decision recorded yet. Run an agent turn first.\n".into(),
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
        let _guard = crate::security::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("champ-rs-routing-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let prev = std::env::var("CHAMP_HOME").ok();
        std::env::set_var("CHAMP_HOME", &dir);

        record_coding_turn("ep1", "ollama", "qwen", "manual pick");
        let text = explain_text();
        assert!(text.contains("ep1"));
        assert!(text.contains("qwen"));
        assert!(routing_state_path().exists());

        if let Some(p) = prev {
            std::env::set_var("CHAMP_HOME", p);
        } else {
            std::env::remove_var("CHAMP_HOME");
        }
        let _ = fs::remove_dir_all(&dir);
    }
}
