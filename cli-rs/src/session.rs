use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{json, Value};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionSummary {
    pub id: String,
    pub model: Option<String>,
    pub messages: usize,
    pub checkpoints: usize,
    pub last_activity_at: i64,
    pub path: PathBuf,
}

pub fn sessions_dir(workspace: &Path) -> PathBuf {
    workspace.join(".champ").join("sessions")
}

pub fn is_valid_session_id(id: &str) -> bool {
    let mut chars = id.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !first.is_ascii_alphanumeric() {
        return false;
    }
    chars.all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '_' || c == '-')
}

// Minimal JSON extraction to avoid external deps (offline-friendly).
// We only need: header {id, createdAt, model}, record kind, messages array len, at timestamps.
#[derive(Debug, Clone)]
struct ParsedLog {
    id: Option<String>,
    created_at: Option<i64>,
    model: Option<String>,
    messages: usize,
    checkpoints: usize,
    last_activity_at: i64,
}

fn extract_string(line: &str, key: &str) -> Option<String> {
    let needle = format!("\"{}\":\"", key);
    let start = line.find(&needle)? + needle.len();
    let rest = &line[start..];
    let mut out = String::new();
    let mut chars = rest.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => {
                let n = chars.next()?;
                match n {
                    '"' => out.push('"'),
                    '\\' => out.push('\\'),
                    'n' => out.push('\n'),
                    't' => out.push('\t'),
                    'r' => out.push('\r'),
                    'u' => {
                        // skip unicode escape best-effort
                        for _ in 0..4 {
                            let _ = chars.next();
                        }
                    }
                    other => out.push(other),
                }
            }
            '"' => return Some(out),
            _ => out.push(c),
        }
    }
    None
}

fn extract_i64(line: &str, key: &str) -> Option<i64> {
    let needle = format!("\"{}\":", key);
    let start = line.find(&needle)? + needle.len();
    let rest = line[start..].trim_start();
    let mut end = 0usize;
    for (idx, ch) in rest.char_indices() {
        if ch == '-' || ch.is_ascii_digit() {
            end = idx + ch.len_utf8();
        } else {
            break;
        }
    }
    if end == 0 {
        return None;
    }
    rest[..end].parse::<i64>().ok()
}

fn extract_kind(line: &str) -> Option<String> {
    extract_string(line, "kind")
}

fn count_messages_in_record(line: &str) -> usize {
    // Count occurrences of `"role":` inside the messages record as a proxy for message objects.
    // TS pushes the full message objects; this matches for well-formed session logs.
    line.matches("\"role\":").count()
}

fn parse_log(raw: &str) -> ParsedLog {
    let mut out = ParsedLog {
        id: None,
        created_at: None,
        model: None,
        messages: 0,
        checkpoints: 0,
        last_activity_at: 0,
    };
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let kind = match extract_kind(trimmed) {
            Some(k) => k,
            None => continue,
        };
        match kind.as_str() {
            "header" => {
                if out.id.is_none() {
                    out.id = extract_string(trimmed, "id");
                    out.created_at = extract_i64(trimmed, "createdAt");
                    out.model = extract_string(trimmed, "model");
                    if let Some(ts) = out.created_at {
                        if ts > out.last_activity_at {
                            out.last_activity_at = ts;
                        }
                    }
                }
            }
            "messages" => {
                out.messages += count_messages_in_record(trimmed);
                if let Some(ts) = extract_i64(trimmed, "at") {
                    if ts > out.last_activity_at {
                        out.last_activity_at = ts;
                    }
                }
            }
            "checkpoint" => {
                out.checkpoints += 1;
                if let Some(ts) = extract_i64(trimmed, "at") {
                    if ts > out.last_activity_at {
                        out.last_activity_at = ts;
                    }
                }
            }
            _ => {}
        }
    }
    if out.last_activity_at == 0 {
        if let Some(ts) = out.created_at {
            out.last_activity_at = ts;
        }
    }
    out
}

pub fn list_sessions(workspace: &Path) -> Result<Vec<SessionSummary>, String> {
    let dir = sessions_dir(workspace);
    let entries = match fs::read_dir(&dir) {
        Ok(e) => e,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(format!("failed to read {}: {e}", dir.display())),
    };

    let mut summaries: Vec<SessionSummary> = Vec::new();
    for entry in entries {
        let entry = match entry {
            Ok(e) => e,
            Err(_) => continue,
        };
        let path = entry.path();
        let is_jsonl = path.extension().and_then(|s| s.to_str()) == Some("jsonl");
        if !is_jsonl {
            continue;
        }
        let raw = match fs::read_to_string(&path) {
            Ok(s) => s,
            Err(_) => continue,
        };
        let parsed = parse_log(&raw);
        let Some(id) = parsed.id else {
            continue;
        };
        summaries.push(SessionSummary {
            id,
            model: parsed.model,
            messages: parsed.messages,
            checkpoints: parsed.checkpoints,
            last_activity_at: parsed.last_activity_at,
            path,
        });
    }

    summaries.sort_by(|a, b| {
        b.last_activity_at
            .cmp(&a.last_activity_at)
            .then_with(|| b.id.cmp(&a.id))
    });
    Ok(summaries)
}

fn format_last_activity_ist(ms: i64) -> String {
    // Compute IST (UTC+5:30) manually to avoid tz deps.
    if ms <= 0 {
        return "unknown".to_string();
    }
    let total_secs = ms.div_euclid(1000);
    let ist_secs = total_secs + (5 * 3600) + (30 * 60);
    let days = ist_secs.div_euclid(86_400);
    let time_of_day = ist_secs.rem_euclid(86_400);
    let hour = time_of_day / 3600;
    let min = (time_of_day % 3600) / 60;
    let sec = time_of_day % 60;
    let (year, month, day) = civil_from_days(days);
    let month_name = match month {
        1 => "Jan",
        2 => "Feb",
        3 => "Mar",
        4 => "Apr",
        5 => "May",
        6 => "Jun",
        7 => "Jul",
        8 => "Aug",
        9 => "Sep",
        10 => "Oct",
        11 => "Nov",
        12 => "Dec",
        _ => "???",
    };
    format!("{day:02} {month_name} {year}, {hour:02}:{min:02}:{sec:02} IST")
}

// Howard Hinnant civil_from_days algorithm (public domain).
fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + if m <= 2 { 1 } else { 0 };
    (year, m, d)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionReplay {
    pub messages: Vec<Value>,
    /// Injected as a system message on resume (TS `resumedHistory()`).
    pub resume_system: Option<String>,
}

/// Load session history for agent resume, matching TS `SessionLog.replay()` +
/// `resumedHistory()` (checkpoint bounding + optional summary/elided context).
pub fn load_session_replay(
    workspace: &Path,
    session_id: &str,
) -> Result<SessionReplay, String> {
    let messages = load_session_messages(workspace, session_id)?;
    let resume_system = load_checkpoint_resume_system(workspace, session_id)?;
    Ok(SessionReplay {
        messages,
        resume_system,
    })
}

fn load_checkpoint_resume_system(
    workspace: &Path,
    session_id: &str,
) -> Result<Option<String>, String> {
    if !is_valid_session_id(session_id) {
        return Err(format!("invalid session id: {session_id}"));
    }
    let path = sessions_dir(workspace).join(format!("{session_id}.jsonl"));
    let raw = match fs::read_to_string(&path) {
        Ok(s) => s,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("failed to read {}: {e}", path.display())),
    };
    let mut message_count = 0usize;
    let mut checkpoint: Option<(usize, String, Option<String>)> = None;
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let record: Value = match serde_json::from_str(trimmed) {
            Ok(v) => v,
            Err(_) => continue,
        };
        match record.get("kind").and_then(|k| k.as_str()) {
            Some("messages") => {
                let n = record
                    .get("messages")
                    .and_then(|m| m.as_array())
                    .map(|a| a.len())
                    .unwrap_or(0);
                message_count += n;
            }
            Some("checkpoint") => {
                let up_to = record
                    .get("upTo")
                    .and_then(|v| v.as_u64())
                    .map(|n| n as usize)
                    .unwrap_or(0);
                let label = record
                    .get("label")
                    .and_then(|v| v.as_str())
                    .unwrap_or("checkpoint")
                    .to_string();
                let summary = record
                    .get("summary")
                    .and_then(|v| v.as_str())
                    .map(str::to_string);
                checkpoint = Some((up_to, label, summary));
            }
            _ => {}
        }
    }
    let Some((up_to, label, summary)) = checkpoint else {
        return Ok(None);
    };
    let elided = up_to.min(message_count);
    let detail = match summary.filter(|s| !s.is_empty()) {
        Some(s) => format!("Summary of earlier context: {s}"),
        None if elided > 0 => format!(
            "Earlier messages are not in context ({elided} elided); ask the user if you need that context."
        ),
        None => {
            "Earlier messages are not in context; ask the user if you need that context.".to_string()
        }
    };
    Ok(Some(format!(
        "This session resumes at checkpoint \"{label}\". {detail}"
    )))
}

/// Load prior chat turns from a session JSONL log, in OpenAI chat API shape.
///
/// All `messages` records are concatenated in order. If a checkpoint exists, only
/// messages after the newest checkpoint's `upTo` index are returned (matches TS
/// `SessionLog.replay()` bounding).
pub fn load_session_messages(
    workspace: &Path,
    session_id: &str,
) -> Result<Vec<Value>, String> {
    if !is_valid_session_id(session_id) {
        return Err(format!("invalid session id: {session_id}"));
    }
    let path = sessions_dir(workspace).join(format!("{session_id}.jsonl"));
    let raw = match fs::read_to_string(&path) {
        Ok(s) => s,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(format!("failed to read {}: {e}", path.display())),
    };
    let mut all_messages: Vec<Value> = Vec::new();
    let mut checkpoint_up_to: Option<usize> = None;
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let record: Value = match serde_json::from_str(trimmed) {
            Ok(v) => v,
            Err(_) => continue,
        };
        let kind = record.get("kind").and_then(|k| k.as_str());
        match kind {
            Some("messages") => {
                let Some(arr) = record.get("messages").and_then(|m| m.as_array()) else {
                    continue;
                };
                for msg in arr {
                    if let Some(openai) = message_to_openai(msg) {
                        all_messages.push(openai);
                    }
                }
            }
            Some("checkpoint") => {
                let up_to = record
                    .get("upTo")
                    .and_then(|v| v.as_u64())
                    .map(|n| n as usize)
                    .unwrap_or(0);
                checkpoint_up_to = Some(up_to);
            }
            _ => {}
        }
    }
    let start = checkpoint_up_to
        .map(|up| up.min(all_messages.len()))
        .unwrap_or(0);
    Ok(all_messages[start..].to_vec())
}

fn flatten_message_content(content: &Value) -> String {
    match content {
        Value::String(s) => s.clone(),
        Value::Array(blocks) => blocks
            .iter()
            .filter_map(|block| {
                let ty = block.get("type").and_then(|t| t.as_str())?;
                match ty {
                    "text" => block.get("text").and_then(|t| t.as_str()).map(str::to_string),
                    "tool_result" => block
                        .get("content")
                        .and_then(|c| c.as_str())
                        .map(str::to_string),
                    _ => None,
                }
            })
            .collect::<Vec<_>>()
            .join(""),
        other => other.as_str().unwrap_or("").to_string(),
    }
}

fn message_to_openai(msg: &Value) -> Option<Value> {
    let role = msg.get("role")?.as_str()?;
    let content_val = msg.get("content").cloned().unwrap_or(json!(""));
    let content = flatten_message_content(&content_val);

    if let Some(tool_calls) = msg.get("tool_calls").and_then(|t| t.as_array()) {
        if !tool_calls.is_empty() {
            return Some(json!({
                "role": "assistant",
                "content": content,
                "tool_calls": tool_calls,
            }));
        }
    }
    if let Some(tool_calls) = msg.get("toolCalls").and_then(|t| t.as_array()) {
        if !tool_calls.is_empty() {
            let mapped: Vec<Value> = tool_calls
                .iter()
                .filter_map(|tc| {
                    let id = tc.get("id")?.as_str()?;
                    let name = tc.get("name")?.as_str()?;
                    let args = tc.get("arguments").cloned().unwrap_or(json!({}));
                    let args_str = if args.is_string() {
                        args.as_str().unwrap_or("{}").to_string()
                    } else {
                        args.to_string()
                    };
                    Some(json!({
                        "id": id,
                        "type": "function",
                        "function": {
                            "name": name,
                            "arguments": args_str,
                        }
                    }))
                })
                .collect();
            if !mapped.is_empty() {
                return Some(json!({
                    "role": "assistant",
                    "content": content,
                    "tool_calls": mapped,
                }));
            }
        }
    }
    if role == "tool" {
        let tool_call_id = msg
            .get("tool_call_id")
            .or_else(|| msg.get("toolCallId"))
            .and_then(|v| v.as_str())
            .unwrap_or("");
        return Some(json!({
            "role": "tool",
            "tool_call_id": tool_call_id,
            "content": content,
        }));
    }
    if content.trim().is_empty() && role != "system" {
        return None;
    }
    Some(json!({
        "role": role,
        "content": content,
    }))
}

pub fn sessions_report(workspace: &Path) -> Result<String, String> {
    let dir = sessions_dir(workspace);
    let sessions = list_sessions(workspace)?;
    let sessions: Vec<SessionSummary> = sessions
        .into_iter()
        .filter(|s| s.messages > 0 || s.checkpoints > 0)
        .collect();
    if sessions.is_empty() {
        return Ok(format!("no sessions in {}\n", dir.display()));
    }
    let mut rows: Vec<String> = Vec::new();
    for s in sessions {
        let last = format_last_activity_ist(s.last_activity_at);
        let model = match &s.model {
            Some(m) => format!("  model={m}"),
            None => String::new(),
        };
        rows.push(format!(
            "{}  messages={}  checkpoints={}  last={}{}",
            s.id, s.messages, s.checkpoints, last, model
        ));
    }
    Ok(format!(
        "sessions in {}\n{}\n",
        dir.display(),
        rows.join("\n")
    ))
}

pub fn export_session(workspace: &Path, session_id: &str, redact: bool) -> Result<String, String> {
    if !is_valid_session_id(session_id) {
        return Err(format!("invalid session id: {session_id}"));
    }
    let path = sessions_dir(workspace).join(format!("{session_id}.jsonl"));
    let raw = fs::read_to_string(&path).map_err(|e| format!("read session: {e}"))?;
    if !redact {
        return Ok(raw);
    }
    Ok(crate::security::scrub_secrets_in_text(&raw))
}

pub fn delete_session(workspace: &Path, session_id: &str) -> Result<(), String> {
    if !is_valid_session_id(session_id) {
        return Err(format!("invalid session id: {session_id}"));
    }
    let path = sessions_dir(workspace).join(format!("{session_id}.jsonl"));
    fs::remove_file(&path).map_err(|e| format!("delete session: {e}"))
}

pub fn prune_empty_sessions(workspace: &Path) -> Result<String, String> {
    let mut removed = 0usize;
    for s in list_sessions(workspace)? {
        if s.messages == 0 && s.checkpoints == 0 {
            let _ = fs::remove_file(&s.path);
            removed += 1;
        }
    }
    Ok(format!("pruned {removed} empty session(s)\n"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn tmp_ws(name: &str) -> PathBuf {
        let base = std::env::temp_dir().join("champ-rs-tests");
        let p = base.join(format!("{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(p.join(".champ").join("sessions")).unwrap();
        p
    }

    #[test]
    fn validates_session_ids_like_ts() {
        assert!(is_valid_session_id("sess-1"));
        assert!(is_valid_session_id("abc.DEF_123"));
        assert!(!is_valid_session_id(""));
        assert!(!is_valid_session_id(".hidden"));
        assert!(!is_valid_session_id("../x"));
        assert!(!is_valid_session_id("a/b"));
        assert!(!is_valid_session_id("-bad"));
    }

    #[test]
    fn lists_sessions_from_jsonl_fixture() {
        let ws = tmp_ws("list");
        let dir = sessions_dir(&ws);
        let log = concat!(
            "{\"v\":1,\"kind\":\"header\",\"id\":\"sess-1\",\"createdAt\":1000,\"workspace\":\"/ws\",\"model\":\"m1\"}\n",
            "{\"v\":1,\"kind\":\"messages\",\"seq\":1,\"at\":2000,\"messages\":[{\"role\":\"user\",\"content\":\"hi\"},{\"role\":\"assistant\",\"content\":\"yo\"}]}\n",
            "{\"v\":1,\"kind\":\"checkpoint\",\"seq\":2,\"at\":3000,\"upTo\":2,\"label\":\"cp\"}\n"
        );
        fs::write(dir.join("sess-1.jsonl"), log).unwrap();

        let sessions = list_sessions(&ws).unwrap();
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].id, "sess-1");
        assert_eq!(sessions[0].model.as_deref(), Some("m1"));
        assert_eq!(sessions[0].messages, 2);
        assert_eq!(sessions[0].checkpoints, 1);
        assert_eq!(sessions[0].last_activity_at, 3000);

        let report = sessions_report(&ws).unwrap();
        assert!(report.contains("sessions in "));
        assert!(report.contains("sess-1  messages=2  checkpoints=1"));
        assert!(report.contains("model=m1"));
        assert!(report.contains("IST"));

        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn empty_workspace_reports_no_sessions() {
        let ws = tmp_ws("empty");
        let report = sessions_report(&ws).unwrap();
        assert!(report.starts_with("no sessions in "));
        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn ignores_non_jsonl_and_headerless_files() {
        let ws = tmp_ws("junk");
        let dir = sessions_dir(&ws);
        fs::write(dir.join("note.txt"), "hello").unwrap();
        fs::write(dir.join("bad.jsonl"), "{not json\n").unwrap();
        let sessions = list_sessions(&ws).unwrap();
        assert!(sessions.is_empty());
        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn load_session_messages_concatenates_records() {
        let ws = tmp_ws("replay");
        let dir = sessions_dir(&ws);
        let log = concat!(
            "{\"v\":1,\"kind\":\"header\",\"id\":\"sess-r\",\"createdAt\":1,\"workspace\":\"/ws\"}\n",
            "{\"v\":1,\"kind\":\"messages\",\"seq\":1,\"at\":2,\"messages\":[{\"role\":\"user\",\"content\":\"a\"},{\"role\":\"assistant\",\"content\":\"b\"}]}\n",
            "{\"v\":1,\"kind\":\"messages\",\"seq\":2,\"at\":3,\"messages\":[{\"role\":\"user\",\"content\":\"c\"}]}\n",
        );
        fs::write(dir.join("sess-r.jsonl"), log).unwrap();
        let msgs = load_session_messages(&ws, "sess-r").unwrap();
        assert_eq!(msgs.len(), 3);
        assert_eq!(msgs[0].get("role").and_then(|r| r.as_str()), Some("user"));
        assert_eq!(
            msgs[0].get("content").and_then(|c| c.as_str()),
            Some("a")
        );
        assert_eq!(
            msgs[2].get("content").and_then(|c| c.as_str()),
            Some("c")
        );
        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn load_session_replay_injects_checkpoint_summary() {
        let ws = tmp_ws("replay-sum");
        let dir = sessions_dir(&ws);
        let log = concat!(
            "{\"v\":1,\"kind\":\"header\",\"id\":\"sess-sum\",\"createdAt\":1,\"workspace\":\"/ws\"}\n",
            "{\"v\":1,\"kind\":\"messages\",\"seq\":1,\"at\":2,\"messages\":[{\"role\":\"user\",\"content\":\"old\"}]}\n",
            "{\"v\":1,\"kind\":\"checkpoint\",\"seq\":2,\"at\":3,\"upTo\":1,\"label\":\"m1\",\"summary\":\"prior work done\"}\n",
            "{\"v\":1,\"kind\":\"messages\",\"seq\":3,\"at\":4,\"messages\":[{\"role\":\"user\",\"content\":\"new\"}]}\n",
        );
        fs::write(dir.join("sess-sum.jsonl"), log).unwrap();
        let replay = load_session_replay(&ws, "sess-sum").unwrap();
        assert_eq!(replay.messages.len(), 1);
        let sys = replay.resume_system.expect("resume context");
        assert!(sys.contains("m1"));
        assert!(sys.contains("prior work done"));
        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn load_session_messages_bounds_at_checkpoint() {
        let ws = tmp_ws("replay-cp");
        let dir = sessions_dir(&ws);
        let log = concat!(
            "{\"v\":1,\"kind\":\"header\",\"id\":\"sess-cp\",\"createdAt\":1,\"workspace\":\"/ws\"}\n",
            "{\"v\":1,\"kind\":\"messages\",\"seq\":1,\"at\":2,\"messages\":[{\"role\":\"user\",\"content\":\"old\"},{\"role\":\"assistant\",\"content\":\"old-r\"}]}\n",
            "{\"v\":1,\"kind\":\"checkpoint\",\"seq\":2,\"at\":3,\"upTo\":2,\"label\":\"milestone\"}\n",
            "{\"v\":1,\"kind\":\"messages\",\"seq\":3,\"at\":4,\"messages\":[{\"role\":\"user\",\"content\":\"new\"}]}\n",
        );
        fs::write(dir.join("sess-cp.jsonl"), log).unwrap();
        let msgs = load_session_messages(&ws, "sess-cp").unwrap();
        assert_eq!(msgs.len(), 1);
        assert_eq!(
            msgs[0].get("content").and_then(|c| c.as_str()),
            Some("new")
        );
        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn load_session_messages_converts_tool_calls() {
        let ws = tmp_ws("replay-tools");
        let dir = sessions_dir(&ws);
        let log = concat!(
            "{\"v\":1,\"kind\":\"header\",\"id\":\"sess-t\",\"createdAt\":1,\"workspace\":\"/ws\"}\n",
            "{\"v\":1,\"kind\":\"messages\",\"seq\":1,\"at\":2,\"messages\":[",
            "{\"role\":\"assistant\",\"content\":\"\",\"toolCalls\":[{\"id\":\"c1\",\"name\":\"read_file\",\"arguments\":{\"path\":\"x\"}}]},",
            "{\"role\":\"tool\",\"toolCallId\":\"c1\",\"content\":\"file body\"}",
            "]}\n",
        );
        fs::write(dir.join("sess-t.jsonl"), log).unwrap();
        let msgs = load_session_messages(&ws, "sess-t").unwrap();
        assert_eq!(msgs.len(), 2);
        let tc = msgs[0].get("tool_calls").and_then(|t| t.as_array()).unwrap();
        assert_eq!(tc[0].get("function").and_then(|f| f.get("name")).and_then(|n| n.as_str()), Some("read_file"));
        assert_eq!(
            msgs[1].get("tool_call_id").and_then(|id| id.as_str()),
            Some("c1")
        );
        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn load_session_messages_missing_file_is_empty() {
        let ws = tmp_ws("replay-miss");
        let msgs = load_session_messages(&ws, "no-such").unwrap();
        assert!(msgs.is_empty());
        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn load_session_messages_rejects_invalid_id() {
        let ws = tmp_ws("replay-bad");
        let err = load_session_messages(&ws, "../evil").unwrap_err();
        assert!(err.contains("invalid session id"));
        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn export_session_redacts_secrets() {
        let ws = tmp_ws("export-redact");
        let dir = sessions_dir(&ws);
        fs::write(
            dir.join("s1.jsonl"),
            r#"{"kind":"header","id":"s1"}
{"kind":"message","role":"user","content":"token sk-secret123abc"}
"#,
        )
        .unwrap();
        let out = export_session(&ws, "s1", true).unwrap();
        assert!(!out.contains("sk-secret123abc"));
        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn sessions_report_errors_when_sessions_path_is_not_directory() {
        let ws = tmp_ws("not-dir");
        let champ = ws.join(".champ");
        // tmp_ws already created .champ/sessions dir; replace it with a file.
        let sessions_path = champ.join("sessions");
        fs::remove_dir_all(&sessions_path).unwrap();
        fs::write(&sessions_path, "not a dir").unwrap();
        let err = sessions_report(&ws).unwrap_err();
        assert!(!err.is_empty());
        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn fault_injection_tolerates_malformed_jsonl_lines_and_orphaned_tool_calls() {
        let ws = tmp_ws("malformed-replay");
        let dir = sessions_dir(&ws);
        let log = concat!(
            "{\"v\":1,\"kind\":\"header\",\"id\":\"sess-bad\",\"createdAt\":1,\"workspace\":\"/ws\"}\n",
            "{corrupt truncated json line without closing brace\n",
            "{\"v\":1,\"kind\":\"messages\",\"seq\":1,\"at\":2,\"messages\":[{\"role\":\"user\",\"content\":\"first\"},{\"role\":\"assistant\",\"content\":\"\",\"toolCalls\":[{\"id\":\"orphan1\",\"name\":\"read_file\",\"arguments\":{\"path\":\"a.rs\"}}]}]}\n",
            "completely invalid line\n",
            "{\"v\":1,\"kind\":\"messages\",\"seq\":2,\"at\":3,\"messages\":[{\"role\":\"user\",\"content\":\"recovered\"}]}\n",
        );
        fs::write(dir.join("sess-bad.jsonl"), log).unwrap();
        let msgs = load_session_messages(&ws, "sess-bad").unwrap();
        assert_eq!(msgs.len(), 3);
        assert_eq!(msgs[0]["content"], "first");
        assert_eq!(msgs[2]["content"], "recovered");
        let _ = fs::remove_dir_all(&ws);
    }
}
