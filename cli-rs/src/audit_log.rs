//! Append-only audit trail for native CLI tool use (`.champ/audit.jsonl`).

use std::path::Path;

use serde_json::json;

pub fn record_tool(
    workspace: &Path,
    tool: &str,
    decision: &str,
    outcome: &str,
    detail: Option<&str>,
) {
    let dir = workspace.join(".champ");
    let _ = std::fs::create_dir_all(&dir);
    let path = dir.join("audit.jsonl");
    let at = chrono_lite_iso();
    let scrubbed = detail.map(crate::security::scrub_secrets_in_text);
    let line = json!({
        "at": at,
        "kind": "tool",
        "tool": tool,
        "policy": decision,
        "outcome": outcome,
        "detail": scrubbed,
    });
    let _ = crate::security::append_line_no_symlink(&path, &line.to_string());
}

#[derive(Debug, Clone)]
pub struct AuditTailEntry {
    pub at: String,
    pub tool: String,
    pub policy: String,
    pub outcome: String,
    pub detail: Option<String>,
}

pub fn tail_events(workspace: &Path, limit: usize) -> Vec<AuditTailEntry> {
    let path = workspace.join(".champ").join("audit.jsonl");
    let Ok(text) = std::fs::read_to_string(&path) else {
        return Vec::new();
    };
    let mut entries = Vec::new();
    for line in text.lines().rev().take(limit) {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(v) = serde_json::from_str::<serde_json::Value>(trimmed) else {
            continue;
        };
        entries.push(AuditTailEntry {
            at: v.get("at").and_then(|x| x.as_str()).unwrap_or("").into(),
            tool: v.get("tool").and_then(|x| x.as_str()).unwrap_or("").into(),
            policy: v.get("policy").and_then(|x| x.as_str()).unwrap_or("").into(),
            outcome: v.get("outcome").and_then(|x| x.as_str()).unwrap_or("").into(),
            detail: v
                .get("detail")
                .and_then(|x| x.as_str())
                .map(str::to_string),
        });
    }
    entries.reverse();
    entries
}

/// Basic integrity hint: non-empty lines must be valid JSON objects.
pub fn hash_chain_status(workspace: &Path) -> &'static str {
    let path = workspace.join(".champ").join("audit.jsonl");
    let Ok(text) = std::fs::read_to_string(&path) else {
        return "no audit log";
    };
    let mut n = 0usize;
    for line in text.lines() {
        if line.trim().is_empty() {
            continue;
        }
        n += 1;
        if serde_json::from_str::<serde_json::Value>(line.trim()).is_err() {
            return "parse error in audit log";
        }
    }
    if n == 0 {
        "empty audit log"
    } else {
        "append-only JSONL (no hash chain configured)"
    }
}

fn chrono_lite_iso() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    format!("{secs}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn appends_audit_line() {
        let ws = std::env::temp_dir().join(format!(
            "champ-audit-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&ws).unwrap();
        record_tool(&ws, "read_file", "ALLOW", "ok", Some("notes"));
        let text = fs::read_to_string(ws.join(".champ/audit.jsonl")).unwrap();
        assert!(text.contains("\"tool\":\"read_file\""));
        let _ = fs::remove_dir_all(&ws);
    }
}