//! Append-only audit trail for native CLI tool use (`.champ/audit.jsonl`).

use std::fs::OpenOptions;
use std::io::Write;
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
    let line = json!({
        "at": at,
        "kind": "tool",
        "tool": tool,
        "policy": decision,
        "outcome": outcome,
        "detail": detail,
    });
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(f, "{}", line);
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