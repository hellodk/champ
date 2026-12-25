//! Hash-chained append-only audit trail for native CLI tool use (`.champ/audit.jsonl`).

use std::fs::File;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde_json::json;

const GENESIS_HASH: &str = "0000000000000000000000000000000000000000000000000000000000000000";
pub const VERIFIED_CHAIN_STATUS: &str = "verified SHA-256 hash chain";
static AUDIT_WRITE_LOCK: Mutex<()> = Mutex::new(());

/// Canonical path to the workspace's `.champ/audit.jsonl` (redirected to local state for SSHFS mounts).
pub fn canonical_audit_path(workspace: &Path) -> PathBuf {
    crate::remote_ssh::effective_local_state_dir(workspace)
        .join(".champ")
        .join("audit.jsonl")
}

fn sha256_hex(data: &[u8]) -> String {
    crate::security::sha256_bytes(data)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

#[allow(clippy::too_many_arguments)]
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
    let canonical = json!([
        at,
        kind,
        tool,
        policy,
        outcome,
        detail,
        prev_hash,
        duration_ms
    ]);
    sha256_hex(canonical.to_string().as_bytes())
}

struct AuditFileLock(File);

impl AuditFileLock {
    fn acquire(workspace: &Path, exclusive: bool) -> Result<Self, String> {
        let lock_path = workspace.join(".champ").join(".audit.lock");
        let f = crate::security::open_no_symlink_rw_under(workspace, &lock_path)?;
        let res = if exclusive { f.lock() } else { f.lock_shared() };
        if let Err(err) = res {
            return Err(format!("lock {}: {err}", lock_path.display()));
        }
        Ok(Self(f))
    }
}

impl Drop for AuditFileLock {
    fn drop(&mut self) {
        let _ = self.0.unlock();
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
    let state_ws = crate::remote_ssh::effective_local_state_dir(workspace);
    let _guard = AUDIT_WRITE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let dir = state_ws.join(".champ");
    if let Err(e) = std::fs::create_dir_all(&dir) {
        eprintln!("champ: audit dir error: {e}");
        return;
    }
    let _file_lock = match AuditFileLock::acquire(&state_ws, true) {
        Ok(lock) => lock,
        Err(e) => {
            eprintln!("champ: audit lock failed (refusing unlocked write): {e}");
            return;
        }
    };
    let path = canonical_audit_path(workspace);
    let at = chrono_lite_iso();
    let scrubbed = detail.map(crate::security::scrub_secrets_in_text);
    // Verify the existing chain before anchoring on its tail; never chain onto corrupt data.
    if let Err(reason) = verify_hash_chain_path(&path) {
        eprintln!("champ: audit chain repair required ({reason}); refusing append");
        return;
    }
    let prev_hash = match last_audit_hash(&path) {
        Ok(h) => h,
        Err(reason) => {
            eprintln!("champ: audit chain repair required ({reason}); refusing append");
            return;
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
    if let Err(e) =
        crate::security::append_line_no_symlink_under(&state_ws, &path, &line.to_string())
    {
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

/// Atomically read a locked snapshot of the canonical `.champ/audit.jsonl` for `workspace`.
pub fn read_audit_snapshot(workspace: &Path) -> Result<String, &'static str> {
    let path = canonical_audit_path(workspace);
    let Some(dir) = path.parent() else {
        return Err("no audit log");
    };
    let Some(state_ws) = dir.parent() else {
        return Err("no audit log");
    };
    if !path.exists() {
        return Err("no audit log");
    }
    let _guard = AUDIT_WRITE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _file_lock = AuditFileLock::acquire(state_ws, false).map_err(|_| "audit lock failed")?;
    std::fs::read_to_string(&path).map_err(|_| "no audit log")
}

/// Read up to `max_records` most-recent JSON audit events (newest-first) from the canonical
/// audit log, bounding both disk read window and total returned serialized bytes to `max_bytes`.
pub fn read_recent_events_json(
    workspace: &Path,
    max_records: usize,
    max_bytes: usize,
) -> Vec<serde_json::Value> {
    if max_records == 0 || max_bytes == 0 {
        return Vec::new();
    }
    let path = canonical_audit_path(workspace);
    let Some(state_ws) = path.parent().and_then(Path::parent) else {
        return Vec::new();
    };
    if !path.exists() {
        return Vec::new();
    }
    let _guard = AUDIT_WRITE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let Ok(_file_lock) = AuditFileLock::acquire(state_ws, false) else {
        return Vec::new();
    };
    let Ok(mut file) = File::open(&path) else {
        return Vec::new();
    };
    let Ok(meta) = file.metadata() else {
        return Vec::new();
    };
    let len = meta.len();
    if len == 0 {
        return Vec::new();
    }
    let tail_window = len.min(max_bytes as u64);
    let truncated_head = len > tail_window;
    if truncated_head && file.seek(SeekFrom::End(-(tail_window as i64))).is_err() {
        return Vec::new();
    }
    let mut buf = Vec::with_capacity(tail_window as usize);
    if file.take(tail_window).read_to_end(&mut buf).is_err() {
        return Vec::new();
    }
    let text = String::from_utf8_lossy(&buf);
    let slice = if truncated_head {
        match text.find('\n') {
            Some(idx) => &text[idx + 1..],
            None => return Vec::new(),
        }
    } else {
        &text
    };
    let mut events = Vec::new();
    let mut total_bytes = 0usize;
    for line in slice.lines().rev() {
        if events.len() >= max_records {
            break;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if total_bytes.saturating_add(trimmed.len()) > max_bytes {
            break;
        }
        if let Ok(val) = serde_json::from_str::<serde_json::Value>(trimmed) {
            total_bytes += trimmed.len();
            events.push(val);
        }
    }
    events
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
            policy: v
                .get("policy")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .into(),
            outcome: v
                .get("outcome")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .into(),
            detail: v.get("detail").and_then(|x| x.as_str()).map(str::to_string),
        });
    }
    entries.reverse();
    entries
}

/// Verify SHA-256 hash chain across raw JSONL audit log contents.
pub fn verify_hash_chain_from_str(text: &str) -> Result<usize, &'static str> {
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
            return Err("repair required: parse error in audit log");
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

/// Verify SHA-256 hash chain directly from a path (caller holds the exclusive file lock).
fn verify_hash_chain_path(path: &Path) -> Result<usize, &'static str> {
    if !path.exists() {
        return Ok(0);
    }
    let text = std::fs::read_to_string(path).map_err(|_| "repair required: cannot read audit log")?;
    verify_hash_chain_from_str(&text)
}

/// Verify SHA-256 hash chain across `.champ/audit.jsonl`.
pub fn verify_hash_chain(workspace: &Path) -> Result<usize, &'static str> {
    let text = read_audit_snapshot(workspace)?;
    verify_hash_chain_from_str(&text)
}

pub fn hash_chain_status(workspace: &Path) -> &'static str {
    match verify_hash_chain(workspace) {
        Ok(_) => VERIFIED_CHAIN_STATUS,
        Err(msg) => msg,
    }
}

/// Format the current UTC instant as RFC 3339 (`YYYY-MM-DDTHH:MM:SSZ`).
fn chrono_lite_iso() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0) as i64;
    let days = secs.div_euclid(86_400);
    let sod = secs.rem_euclid(86_400);
    let hour = sod / 3600;
    let minute = (sod % 3600) / 60;
    let second = sod % 60;
    // Civil date from days since 1970-01-01 (Gregorian calendar, UTC only).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!("{y:04}-{m:02}-{d:02}T{hour:02}:{minute:02}:{second:02}Z")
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

    #[test]
    fn audit_timestamps_are_rfc3339_utc() {
        let ws = std::env::temp_dir().join(format!("champ-audit-ts-{}", std::process::id()));
        let _ = fs::remove_dir_all(&ws);
        fs::create_dir_all(&ws).unwrap();
        record_tool(&ws, "read_file", "ALLOW", "ok", None);
        let text = fs::read_to_string(ws.join(".champ/audit.jsonl")).unwrap();
        let v: serde_json::Value = serde_json::from_str(text.lines().next().unwrap()).unwrap();
        let at = v["at"].as_str().unwrap();
        assert!(
            at.ends_with('Z') && at.len() == 20 && at[10..].starts_with('T'),
            "expected RFC3339 UTC timestamp, got {at}"
        );
        assert!(at[..10].bytes().all(|b| b.is_ascii_digit() || b == b'-'));
        assert!(at[11..19].bytes().all(|b| b.is_ascii_digit() || b == b':'));
        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn corrupt_audit_tail_fails_verification_and_blocks_further_appends() {
        let ws = std::env::temp_dir().join(format!("champ-audit-corrupt-{}", std::process::id()));
        let _ = fs::remove_dir_all(&ws);
        fs::create_dir_all(&ws).unwrap();
        fs::create_dir_all(ws.join(".champ")).unwrap();
        record_tool(&ws, "read_file", "ALLOW", "ok", None);
        let path = ws.join(".champ/audit.jsonl");
        let mut text = fs::read_to_string(&path).unwrap();
        text.push_str("{corrupt tail\n");
        fs::write(&path, &text).unwrap();

        let err = verify_hash_chain(&ws).unwrap_err();
        assert!(err.contains("repair required"), "got {err}");
        let before = fs::read_to_string(&path).unwrap();
        record_tool(&ws, "write_file", "ALLOW", "ok", None);
        assert_eq!(fs::read_to_string(&path).unwrap(), before);
        let _ = fs::remove_dir_all(&ws);
    }
}
