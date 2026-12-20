//! Hash-chained append-only audit trail for native CLI tool use (`.champ/audit.jsonl`).

use std::fs::File;
use std::io::{BufRead, BufReader, Seek, SeekFrom};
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
    // Canonical JSON array avoids delimiter collisions and preserves Option<str> distinction.
    let canonical = json!([at, kind, tool, policy, outcome, detail, prev_hash, duration_ms]);
    sha256_hex(canonical.to_string().as_bytes())
}

#[cfg(unix)]
struct AuditFileLock(File);

#[cfg(unix)]
impl AuditFileLock {
    fn acquire(workspace: &Path, exclusive: bool) -> Result<Self, String> {
        use std::os::unix::io::AsRawFd;
        let lock_path = workspace.join(".champ").join(".audit.lock");
        let f = crate::security::open_no_symlink_rw_under(workspace, &lock_path)?;
        let op = if exclusive {
            libc::LOCK_EX
        } else {
            libc::LOCK_SH
        };
        loop {
            let rc = unsafe { libc::flock(f.as_raw_fd(), op) };
            if rc == 0 {
                return Ok(Self(f));
            }
            let err = std::io::Error::last_os_error();
            if err.raw_os_error() == Some(libc::EINTR) {
                continue;
            }
            return Err(format!("flock {}: {err}", lock_path.display()));
        }
    }
}

#[cfg(unix)]
impl Drop for AuditFileLock {
    fn drop(&mut self) {
        use std::os::unix::io::AsRawFd;
        unsafe {
            libc::flock(self.0.as_raw_fd(), libc::LOCK_UN);
        }
    }
}

fn read_last_non_empty_line(path: &Path) -> Option<String> {
    let f = File::open(path).ok()?;
    let len = f.metadata().ok()?.len();
    if len == 0 {
        return None;
    }
    let tail_window = len.min(64 * 1024);
    let mut reader = BufReader::new(f);
    if reader.seek(SeekFrom::End(-(tail_window as i64))).is_err() {
        return None;
    }
    let mut last: Option<String> = None;
    for line in reader.lines().map_while(Result::ok) {
        let t = line.trim();
        if !t.is_empty() {
            last = Some(t.to_string());
        }
    }
    last
}

fn last_audit_hash(path: &Path) -> Result<String, &'static str> {
    let Some(last) = read_last_non_empty_line(path) else {
        return Ok(GENESIS_HASH.to_string());
    };
    let Ok(v) = serde_json::from_str::<serde_json::Value>(&last) else {
        return Err("corrupt trailing audit line");
    };
    if let Some(h) = v.get("hash").and_then(|x| x.as_str()) {
        Ok(h.to_string())
    } else {
        Ok(sha256_hex(last.as_bytes()))
    }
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
    if let Err(e) = std::fs::create_dir_all(&dir) {
        eprintln!("champ: audit dir error: {e}");
        return;
    }
    #[cfg(unix)]
    let _file_lock = match AuditFileLock::acquire(workspace, true) {
        Ok(lock) => lock,
        Err(e) => {
            eprintln!("champ: audit lock failed (refusing unlocked write): {e}");
            return;
        }
    };
    let path = dir.join("audit.jsonl");
    let at = chrono_lite_iso();
    let scrubbed = detail.map(crate::security::scrub_secrets_in_text);
    let prev_hash = match last_audit_hash(&path) {
        Ok(h) => h,
        Err(reason) => {
            eprintln!("champ: audit chain warning ({reason}); anchoring on file tail digest");
            read_last_non_empty_line(&path)
                .map(|s| sha256_hex(s.as_bytes()))
                .unwrap_or_else(|| GENESIS_HASH.to_string())
        }
    };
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
    if let Err(e) = crate::security::append_line_no_symlink_under(workspace, &path, &line.to_string()) {
        eprintln!("champ: audit write failed: {e}");
    }
}

#[derive(Debug, Clone)]
pub struct AuditTailEntry {
    pub at: String,
    pub tool: String,
    pub policy: String,
    pub outcome: String,
    pub detail: Option<String>,
}

fn read_audit_snapshot(workspace: &Path) -> Result<String, &'static str> {
    let dir = workspace.join(".champ");
    let path = dir.join("audit.jsonl");
    if !path.exists() {
        return Err("no audit log");
    }
    let _guard = AUDIT_WRITE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    #[cfg(unix)]
    let _file_lock = AuditFileLock::acquire(workspace, false).map_err(|_| "audit lock failed")?;
    std::fs::read_to_string(&path).map_err(|_| "no audit log")
}

pub fn tail_events(workspace: &Path, limit: usize) -> Vec<AuditTailEntry> {
    let Ok(text) = read_audit_snapshot(workspace) else {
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
    let text = read_audit_snapshot(workspace)?;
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