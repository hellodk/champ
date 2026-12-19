//! Hash-chained append-only audit trail for native CLI tool use (`.champ/audit.jsonl`).

use std::path::Path;
use std::sync::Mutex;

use serde_json::json;

const GENESIS_HASH: &str = "0000000000000000000000000000000000000000000000000000000000000000";
static AUDIT_WRITE_LOCK: Mutex<()> = Mutex::new(());

fn sha256_hex(data: &[u8]) -> String {
    crate::security::sha256_bytes(data)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn entry_hash(
    at: &str,
    kind: &str,
    tool: &str,
    policy: &str,
    outcome: &str,
    detail: Option<&str>,
    prev_hash: &str,
    duration_ms: Option<u64>,
) -> String {
    let payload = format!(
        "{at}|{kind}|{tool}|{policy}|{outcome}|{}|{prev_hash}|{}",
        detail.unwrap_or(""),
        duration_ms.map(|d| d.to_string()).unwrap_or_default()
    );
    sha256_hex(payload.as_bytes())
}

fn last_audit_hash(path: &Path) -> String {
    let Ok(text) = std::fs::read_to_string(path) else {
        return GENESIS_HASH.to_string();
    };
    for line in text.lines().rev() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(trimmed) {
            if let Some(h) = v.get("hash").and_then(|x| x.as_str()) {
                return h.to_string();
            }
            return sha256_hex(trimmed.as_bytes());
        }
    }
    GENESIS_HASH.to_string()
}

pub fn record_tool(
    workspace: &Path,
    tool: &str,
    decision: &str,
    outcome: &str,
    detail: Option<&str>,
) {
    record_tool_with_duration(workspace, tool, decision, outcome, detail, None);
}

pub fn record_tool_with_duration(
    workspace: &Path,
    tool: &str,
    decision: &str,
    outcome: &str,
    detail: Option<&str>,
    duration_ms: Option<u64>,
) {
    let _guard = AUDIT_WRITE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let dir = workspace.join(".champ");
    let _ = std::fs::create_dir_all(&dir);
    let path = dir.join("audit.jsonl");
    let at = chrono_lite_iso();
    let scrubbed = detail.map(crate::security::scrub_secrets_in_text);
    let prev_hash = last_audit_hash(&path);
    let hash = entry_hash(
        &at,
        "tool",
        tool,
        decision,
        outcome,
        scrubbed.as_deref(),
        &prev_hash,
        duration_ms,
    );
    let mut line = json!({
        "at": at,
        "kind": "tool",
        "tool": tool,
        "policy": decision,
        "outcome": outcome,
        "detail": scrubbed,
        "prevHash": prev_hash,
        "hash": hash,
    });
    if let Some(ms) = duration_ms {
        line["durationMs"] = json!(ms);
    }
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

/// Verify SHA-256 hash chain across `.champ/audit.jsonl`.
pub fn verify_hash_chain(workspace: &Path) -> Result<usize, &'static str> {
    let path = workspace.join(".champ").join("audit.jsonl");
    let Ok(text) = std::fs::read_to_string(&path) else {
        return Err("no audit log");
    };
    let mut n = 0usize;
    let mut expected_prev = GENESIS_HASH.to_string();
    let mut saw_unchained = false;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        n += 1;
        let Ok(v) = serde_json::from_str::<serde_json::Value>(trimmed) else {
            return Err("parse error in audit log");
        };
        let Some(hash) = v.get("hash").and_then(|x| x.as_str()) else {
            saw_unchained = true;
            expected_prev = sha256_hex(trimmed.as_bytes());
            continue;
        };
        let prev = v.get("prevHash").and_then(|x| x.as_str()).unwrap_or("");
        if prev != expected_prev {
            return Err("tampered audit log (prevHash mismatch)");
        }
        let at = v.get("at").and_then(|x| x.as_str()).unwrap_or("");
        let kind = v.get("kind").and_then(|x| x.as_str()).unwrap_or("");
        let tool = v.get("tool").and_then(|x| x.as_str()).unwrap_or("");
        let policy = v.get("policy").and_then(|x| x.as_str()).unwrap_or("");
        let outcome = v.get("outcome").and_then(|x| x.as_str()).unwrap_or("");
        let detail = v.get("detail").and_then(|x| x.as_str());
        let duration_ms = v.get("durationMs").and_then(|x| x.as_u64());
        let recomputed = entry_hash(at, kind, tool, policy, outcome, detail, prev, duration_ms);
        if recomputed != hash {
            return Err("tampered audit log (hash mismatch)");
        }
        expected_prev = hash.to_string();
    }
    if n == 0 {
        return Err("empty audit log");
    }
    if saw_unchained {
        return Err("append-only JSONL (contains legacy unchained entries)");
    }
    Ok(n)
}

pub fn hash_chain_status(workspace: &Path) -> &'static str {
    match verify_hash_chain(workspace) {
        Ok(_) => "verified SHA-256 hash chain",
        Err(msg) => msg,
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
    fn appends_hash_chained_audit_lines_and_detects_tampering() {
        let ws = std::env::temp_dir().join(format!(
            "champ-audit-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&ws).unwrap();
        record_tool(&ws, "read_file", "ALLOW", "ok", Some("notes"));
        record_tool_with_duration(&ws, "write_file", "ALLOW", "ok", Some("a.rs"), Some(12));
        assert_eq!(verify_hash_chain(&ws), Ok(2));
        assert_eq!(hash_chain_status(&ws), "verified SHA-256 hash chain");

        let path = ws.join(".champ/audit.jsonl");
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("\"tool\":\"read_file\""));
        assert!(text.contains("\"prevHash\":"));
        assert!(text.contains("\"durationMs\":12"));

        // Tampering with an entry must fail verification.
        let tampered = text.replacen("read_file", "delete_file", 1);
        fs::write(&path, tampered).unwrap();
        assert_eq!(
            verify_hash_chain(&ws),
            Err("tampered audit log (hash mismatch)")
        );
        let _ = fs::remove_dir_all(&ws);
    }
}