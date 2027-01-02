use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{json, Value};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionSummary {
    pub id: String,
    pub created_at: Option<i64>,
    pub model: Option<String>,
    pub messages: usize,
    pub checkpoints: usize,
    pub last_activity_at: i64,
    pub preview: Option<String>,
    pub path: PathBuf,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionDiscoveryBudget {
    pub max_entries: usize,
    pub max_bytes: u64,
    pub max_entry_bytes: u64,
}

pub const TUI_SESSION_DISCOVERY_BUDGET: SessionDiscoveryBudget = SessionDiscoveryBudget {
    max_entries: 200,
    max_bytes: 8 * 1024 * 1024,
    max_entry_bytes: 512 * 1024,
};

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct BoundedSessionDiscovery {
    pub sessions: Vec<SessionSummary>,
    pub omitted_entries: usize,
    pub oversized_entries: usize,
    pub invalid_entries: usize,
    pub bytes_read: u64,
}

pub fn sessions_dir(workspace: &Path) -> PathBuf {
    crate::remote_ssh::effective_local_state_dir(workspace)
        .join(".champ")
        .join("sessions")
}

/// Return the validated session directory, or `None` when the store has not been created.
/// The `.champ` and `sessions` components must be real directories, never symlinks.
fn validated_sessions_dir(workspace: &Path) -> Result<Option<PathBuf>, String> {
    let base = crate::remote_ssh::effective_local_state_dir(workspace)
        .canonicalize()
        .map_err(|e| format!("failed to resolve session state directory: {e}"))?;
    let champ = base.join(".champ");
    let sessions = champ.join("sessions");
    for (label, path) in [(".champ", &champ), ("sessions", &sessions)] {
        match fs::symlink_metadata(path) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => {
                return Err(format!(
                    "failed to inspect session {label} directory {}: {error}",
                    path.display()
                ))
            }
            Ok(metadata) if metadata.file_type().is_symlink() || !metadata.file_type().is_dir() => {
                return Err(format!(
                    "session {label} path is not a real directory: {}",
                    path.display()
                ))
            }
            Ok(_) => {}
        }
    }
    let canonical = sessions
        .canonicalize()
        .map_err(|e| format!("failed to resolve session directory: {e}"))?;
    if !canonical.starts_with(&base) {
        return Err("session directory escapes its state directory".into());
    }
    Ok(Some(canonical))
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

#[derive(Debug, Clone)]
struct ParsedLog {
    id: Option<String>,
    created_at: Option<i64>,
    model: Option<String>,
    messages: usize,
    checkpoints: usize,
    last_activity_at: i64,
    preview: Option<String>,
}

fn extract_prompt_preview(raw: &str) -> Option<String> {
    let single = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if single.is_empty() {
        return None;
    }
    const MAX_PREVIEW_CHARS: usize = 60;
    if single.chars().count() <= MAX_PREVIEW_CHARS {
        Some(single)
    } else {
        let mut s: String = single.chars().take(MAX_PREVIEW_CHARS - 1).collect();
        s.push('…');
        Some(s)
    }
}

fn parse_log(raw: &str) -> ParsedLog {
    let mut out = ParsedLog {
        id: None,
        created_at: None,
        model: None,
        messages: 0,
        checkpoints: 0,
        last_activity_at: 0,
        preview: None,
    };
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(record) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };
        let Some(kind) = record.get("kind").and_then(|k| k.as_str()) else {
            continue;
        };
        match kind {
            "header" => {
                if out.id.is_none() {
                    out.id = record
                        .get("id")
                        .and_then(|v| v.as_str())
                        .map(str::to_string);
                    out.created_at = record.get("createdAt").and_then(|v| v.as_i64());
                    out.model = record
                        .get("model")
                        .and_then(|v| v.as_str())
                        .map(str::to_string);
                    if let Some(ts) = out.created_at {
                        if ts > out.last_activity_at {
                            out.last_activity_at = ts;
                        }
                    }
                }
            }
            "messages" => {
                let msgs = record.get("messages").and_then(|m| m.as_array());
                let count = msgs.map(|a| a.len()).unwrap_or(0);
                if out.preview.is_none() {
                    if let Some(arr) = msgs {
                        for msg in arr {
                            if msg.get("role").and_then(|r| r.as_str()) == Some("user") {
                                if let Some(content) = msg.get("content").and_then(|c| c.as_str()) {
                                    if let Some(p) = extract_prompt_preview(content) {
                                        out.preview = Some(p);
                                        break;
                                    }
                                }
                            }
                        }
                    }
                }
                out.messages += count;
                if let Some(ts) = record.get("at").and_then(|v| v.as_i64()) {
                    if ts > out.last_activity_at {
                        out.last_activity_at = ts;
                    }
                }
            }
            "checkpoint" => {
                out.checkpoints += 1;
                if let Some(ts) = record.get("at").and_then(|v| v.as_i64()) {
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
    let Some(dir) = validated_sessions_dir(workspace)? else {
        return Ok(Vec::new());
    };
    let entries = match fs::read_dir(&dir) {
        Ok(e) => e,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(format!("failed to read {}: {e}", dir.display())),
    };

    let mut summaries: Vec<SessionSummary> = Vec::new();
    let mut seen_ids = HashSet::new();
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
        let Some(id) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        if !is_valid_session_id(id) {
            continue;
        }
        let Ok(metadata) = fs::symlink_metadata(&path) else {
            continue;
        };
        if metadata.file_type().is_symlink() || !metadata.file_type().is_file() {
            continue;
        }
        if ensure_session_path_contained(workspace, id, &path).is_err() {
            continue;
        }
        let raw = match read_validated_session_file(workspace, id, &path) {
            Ok(s) => s,
            Err(_) => continue,
        };
        let parsed = parse_log(&raw);
        if parsed.id.as_deref() != Some(id) || !seen_ids.insert(id.to_string()) {
            continue;
        }
        summaries.push(SessionSummary {
            id: id.to_string(),
            created_at: parsed.created_at,
            model: parsed.model,
            messages: parsed.messages,
            checkpoints: parsed.checkpoints,
            last_activity_at: parsed.last_activity_at,
            preview: parsed.preview,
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

pub fn discover_sessions_bounded(
    workspace: &Path,
    budget: SessionDiscoveryBudget,
) -> Result<BoundedSessionDiscovery, String> {
    let Some(dir) = validated_sessions_dir(workspace)? else {
        return Ok(BoundedSessionDiscovery::default());
    };
    let entries = match fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(BoundedSessionDiscovery::default())
        }
        Err(error) => return Err(format!("failed to read {}: {error}", dir.display())),
    };

    let mut paths = Vec::new();
    let mut discovery = BoundedSessionDiscovery::default();
    let mut seen_ids = HashSet::new();
    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(_) => {
                discovery.invalid_entries += 1;
                continue;
            }
        };
        let path = entry.path();
        if path.extension().and_then(|extension| extension.to_str()) == Some("jsonl") {
            paths.push(path);
        }
    }
    paths.sort_by(|a, b| a.file_name().cmp(&b.file_name()));

    for (index, path) in paths.into_iter().enumerate() {
        if index >= budget.max_entries {
            discovery.omitted_entries += 1;
            continue;
        }

        let metadata = match fs::symlink_metadata(&path) {
            Ok(metadata) if metadata.file_type().is_file() && !metadata.file_type().is_symlink() => {
                metadata
            }
            _ => {
                discovery.invalid_entries += 1;
                continue;
            }
        };
        let Some(id) = path
            .file_stem()
            .and_then(|s| s.to_str())
            .filter(|id| is_valid_session_id(id))
        else {
            discovery.invalid_entries += 1;
            continue;
        };
        if ensure_session_path_contained(workspace, id, &path).is_err() {
            discovery.invalid_entries += 1;
            continue;
        }
        let file_bytes = metadata.len();
        if file_bytes > budget.max_entry_bytes {
            discovery.oversized_entries += 1;
            continue;
        }
        if file_bytes > budget.max_bytes.saturating_sub(discovery.bytes_read) {
            discovery.omitted_entries += 1;
            continue;
        }

        let file_name = path.file_name().unwrap_or_default().to_string_lossy();
        let safe_file = match crate::agent::contained_fs::ContainedPath::open_read(
            &crate::remote_ssh::effective_local_state_dir(workspace),
            &format!(".champ/sessions/{file_name}"),
        ) {
            Ok(file) => file,
            Err(_) => {
                discovery.invalid_entries += 1;
                continue;
            }
        };
        let raw = match safe_file.read_bytes_capped(file_bytes as usize) {
            Ok(raw) => raw,
            Err(_) => {
                discovery.invalid_entries += 1;
                continue;
            }
        };
        discovery.bytes_read = discovery.bytes_read.saturating_add(raw.len() as u64);
        if raw.len() as u64 != file_bytes {
            discovery.invalid_entries += 1;
            continue;
        }

        let raw = match String::from_utf8(raw) {
            Ok(raw) => raw,
            Err(_) => {
                discovery.invalid_entries += 1;
                continue;
            }
        };
        let parsed = parse_log(&raw);
        let Some(header_id) = parsed.id.filter(|header_id| is_valid_session_id(header_id)) else {
            discovery.invalid_entries += 1;
            continue;
        };
        if !seen_ids.insert(header_id.clone()) {
            discovery.invalid_entries += 1;
            continue;
        }
        discovery.sessions.push(SessionSummary {
            id: header_id,
            created_at: parsed.created_at,
            model: parsed.model,
            messages: parsed.messages,
            checkpoints: parsed.checkpoints,
            last_activity_at: parsed.last_activity_at,
            preview: parsed.preview,
            path,
        });
    }

    discovery.sessions.sort_by(|a, b| {
        b.last_activity_at
            .cmp(&a.last_activity_at)
            .then_with(|| b.id.cmp(&a.id))
    });
    Ok(discovery)
}

pub fn format_last_activity_ist(ms: i64) -> String {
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

pub fn format_relative_age(ms: i64, now_ms: i64) -> String {
    if ms <= 0 || now_ms <= 0 {
        return "unknown".to_string();
    }
    let delta_secs = now_ms.saturating_sub(ms).max(0) / 1000;
    if delta_secs < 60 {
        "just now".to_string()
    } else if delta_secs < 3600 {
        format!("{}m ago", delta_secs / 60)
    } else if delta_secs < 86_400 {
        format!("{}h ago", delta_secs / 3600)
    } else {
        format!("{}d ago", delta_secs / 86_400)
    }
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
pub fn load_session_replay(workspace: &Path, session_id: &str) -> Result<SessionReplay, String> {
    let Some(path) = resolve_session_path(workspace, session_id)? else {
        return Ok(SessionReplay {
            messages: Vec::new(),
            resume_system: None,
        });
    };
    load_session_replay_from_path(workspace, session_id, &path)
}

/// Load a session from the exact path associated with a validated session row.
pub fn load_session_replay_from_path(
    workspace: &Path,
    session_id: &str,
    path: &Path,
) -> Result<SessionReplay, String> {
    let messages = load_session_messages_from_path(workspace, session_id, path)?;
    let resume_system = load_checkpoint_resume_system_from_path(workspace, session_id, path)?;
    Ok(SessionReplay {
        messages,
        resume_system,
    })
}

/// Only explicit context-compaction checkpoints bound replay; automatic `pre-mutation`
/// file checkpoints must not elide conversation history on resume.
fn checkpoint_elides_messages(label: &str) -> bool {
    label == "compaction"
}

fn load_checkpoint_resume_system_from_path(
    workspace: &Path,
    session_id: &str,
    path: &Path,
) -> Result<Option<String>, String> {
    let raw = read_validated_session_file(workspace, session_id, path)?;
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
                let label = record
                    .get("label")
                    .and_then(|v| v.as_str())
                    .unwrap_or("checkpoint");
                if !checkpoint_elides_messages(label) {
                    continue;
                }
                let up_to = record
                    .get("upTo")
                    .and_then(|v| v.as_u64())
                    .map(|n| n as usize)
                    .unwrap_or(0);
                let summary = record
                    .get("summary")
                    .and_then(|v| v.as_str())
                    .map(str::to_string);
                checkpoint = Some((up_to, label.to_string(), summary));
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
pub fn load_session_messages(workspace: &Path, session_id: &str) -> Result<Vec<Value>, String> {
    let Some(path) = resolve_session_path(workspace, session_id)? else {
        return Ok(Vec::new());
    };
    load_session_messages_from_path(workspace, session_id, &path)
}

/// Load messages from the exact path associated with a validated session row.
pub fn load_session_messages_from_path(
    workspace: &Path,
    session_id: &str,
    path: &Path,
) -> Result<Vec<Value>, String> {
    let raw = read_validated_session_file(workspace, session_id, path)?;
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
                let label = record
                    .get("label")
                    .and_then(|v| v.as_str())
                    .unwrap_or("checkpoint");
                if !checkpoint_elides_messages(label) {
                    continue;
                }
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
    let mut start = checkpoint_up_to
        .map(|up| up.min(all_messages.len()))
        .unwrap_or(0);
    // Preserve assistant tool_calls <-> tool response pairing across checkpoint boundaries.
    if start < all_messages.len()
        && all_messages[start].get("role").and_then(|r| r.as_str()) == Some("tool")
    {
        let mut back = start;
        while back > 0
            && all_messages[back - 1].get("role").and_then(|r| r.as_str()) == Some("tool")
        {
            back -= 1;
        }
        let has_owning_assistant = back > 0
            && all_messages[back - 1].get("role").and_then(|r| r.as_str()) == Some("assistant")
            && all_messages[back - 1]
                .get("tool_calls")
                .and_then(|t| t.as_array())
                .is_some_and(|a| !a.is_empty());
        if has_owning_assistant {
            start = back - 1;
        } else {
            while start < all_messages.len()
                && all_messages[start].get("role").and_then(|r| r.as_str()) == Some("tool")
            {
                start += 1;
            }
        }
    }
    Ok(normalize_tool_call_boundaries(&all_messages[start..]))
}

fn resolve_session_path(workspace: &Path, session_id: &str) -> Result<Option<PathBuf>, String> {
    if !is_valid_session_id(session_id) {
        return Err(format!("invalid session id: {session_id}"));
    }
    let Some(dir) = validated_sessions_dir(workspace)? else {
        return Ok(None);
    };
    let path = dir.join(format!("{session_id}.jsonl"));
    match fs::symlink_metadata(&path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("failed to inspect {}: {e}", path.display())),
        Ok(_) => {
            let _ = read_validated_session_file(workspace, session_id, &path)?;
            Ok(Some(path))
        }
    }
}

fn ensure_session_path_contained(
    workspace: &Path,
    session_id: &str,
    path: &Path,
) -> Result<PathBuf, String> {
    if !is_valid_session_id(session_id) {
        return Err(format!("invalid session id: {session_id}"));
    }
    let dir = validated_sessions_dir(workspace)?
        .ok_or_else(|| "session directory does not exist".to_string())?;
    let filename_id = path.file_stem().and_then(|s| s.to_str());
    if path.extension().and_then(|s| s.to_str()) != Some("jsonl") || filename_id != Some(session_id)
    {
        return Err(format!(
            "session path does not match session id: {}",
            path.display()
        ));
    }
    let Some(parent) = path.parent() else {
        return Err(format!(
            "session path does not match session id: {}",
            path.display()
        ));
    };
    let parent_meta = fs::symlink_metadata(parent)
        .map_err(|e| format!("failed to inspect session parent {}: {e}", parent.display()))?;
    if parent_meta.file_type().is_symlink() || !parent_meta.file_type().is_dir() {
        return Err(format!(
            "session path does not match session id: {}",
            path.display()
        ));
    }
    let parent_canon = fs::canonicalize(parent)
        .map_err(|e| format!("failed to resolve session parent {}: {e}", parent.display()))?;
    let sessions_canon = fs::canonicalize(&dir)
        .map_err(|e| format!("failed to resolve sessions directory {}: {e}", dir.display()))?;
    if parent_canon != sessions_canon {
        return Err(format!(
            "session path does not match session id: {}",
            path.display()
        ));
    }
    let meta = fs::symlink_metadata(path)
        .map_err(|e| format!("failed to inspect {}: {e}", path.display()))?;
    if meta.file_type().is_symlink() || !meta.file_type().is_file() {
        return Err(format!(
            "session path is not a regular file: {}",
            path.display()
        ));
    }
    let workspace_canon = fs::canonicalize(crate::remote_ssh::effective_local_state_dir(workspace))
        .map_err(|e| format!("failed to resolve workspace {}: {e}", workspace.display()))?;
    let path_canon = fs::canonicalize(path)
        .map_err(|e| format!("failed to resolve session path {}: {e}", path.display()))?;
    if !path_canon.starts_with(&workspace_canon) {
        return Err(format!(
            "session path escapes workspace: {}",
            path.display()
        ));
    }
    if !path_canon.starts_with(&sessions_canon) {
        return Err(format!(
            "session path escapes sessions directory: {}",
            path.display()
        ));
    }
    Ok(path_canon)
}

fn read_validated_session_file(
    workspace: &Path,
    session_id: &str,
    path: &Path,
) -> Result<String, String> {
    let _ = ensure_session_path_contained(workspace, session_id, path)?;
    #[cfg(unix)]
    let raw = crate::agent::contained_fs::ContainedPath::open_read(
        &crate::remote_ssh::effective_local_state_dir(workspace),
        &format!(".champ/sessions/{session_id}.jsonl"),
    )
    .and_then(|safe| safe.read_to_string())
    .map_err(|e| format!("failed to read {}: {e}", path.display()))?;
    #[cfg(not(unix))]
    let raw =
        fs::read_to_string(path).map_err(|e| format!("failed to read {}: {e}", path.display()))?;
    let header_id = parse_log(&raw).id;
    if header_id.as_deref() != Some(session_id) {
        return Err(format!(
            "session header id does not match filename: {}",
            path.display()
        ));
    }
    Ok(raw)
}

fn normalize_tool_call_boundaries(msgs: &[Value]) -> Vec<Value> {
    let mut out = Vec::with_capacity(msgs.len());
    let mut i = 0;
    while i < msgs.len() {
        let msg = &msgs[i];
        let role = msg.get("role").and_then(|r| r.as_str()).unwrap_or("");
        if role == "tool" {
            // Orphan tool response with no preceding active assistant tool_calls block.
            i += 1;
            continue;
        }
        if role == "assistant" {
            if let Some(tool_calls) = msg.get("tool_calls").and_then(|t| t.as_array()) {
                if !tool_calls.is_empty() {
                    let expected_ids: Vec<&str> = tool_calls
                        .iter()
                        .filter_map(|tc| tc.get("id").and_then(|v| v.as_str()))
                        .filter(|id| !id.is_empty())
                        .collect();
                    let mut j = i + 1;
                    let mut matched_tools = Vec::new();
                    let mut matched_ids = std::collections::HashSet::new();
                    while j < msgs.len()
                        && msgs[j].get("role").and_then(|r| r.as_str()) == Some("tool")
                    {
                        let tc_id = msgs[j]
                            .get("tool_call_id")
                            .and_then(|v| v.as_str())
                            .unwrap_or("");
                        if !tc_id.is_empty()
                            && expected_ids.contains(&tc_id)
                            && matched_ids.insert(tc_id.to_string())
                        {
                            matched_tools.push(msgs[j].clone());
                        }
                        j += 1;
                    }
                    let all_matched = !expected_ids.is_empty()
                        && expected_ids.len() == tool_calls.len()
                        && expected_ids.iter().all(|id| matched_ids.contains(*id));
                    if all_matched {
                        out.push(msg.clone());
                        out.extend(matched_tools);
                    } else {
                        let content = msg.get("content").and_then(|c| c.as_str()).unwrap_or("");
                        if !content.trim().is_empty() {
                            out.push(json!({
                                "role": "assistant",
                                "content": content,
                            }));
                        }
                    }
                    i = j;
                    continue;
                }
            }
        }
        out.push(msg.clone());
        i += 1;
    }
    out
}

fn flatten_message_content(content: &Value) -> String {
    match content {
        Value::String(s) => s.clone(),
        Value::Array(blocks) => blocks
            .iter()
            .filter_map(|block| {
                let ty = block.get("type").and_then(|t| t.as_str())?;
                match ty {
                    "text" => block
                        .get("text")
                        .and_then(|t| t.as_str())
                        .map(str::to_string),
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
    let Some(dir) = validated_sessions_dir(workspace)? else {
        return Ok(format!("no sessions in {}\n", sessions_dir(workspace).display()));
    };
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
    let path = resolve_session_path(workspace, session_id)?
        .ok_or_else(|| format!("session not found: {session_id}"))?;
    let raw = read_validated_session_file(workspace, session_id, &path)?;
    if !redact {
        return Ok(raw);
    }
    let mut out = String::with_capacity(raw.len());
    for chunk in raw.split_inclusive('\n') {
        if let Some(line) = chunk.strip_suffix("\r\n") {
            out.push_str(&crate::security::scrub_secrets_unbounded(line));
            out.push_str("\r\n");
        } else if let Some(line) = chunk.strip_suffix('\n') {
            out.push_str(&crate::security::scrub_secrets_unbounded(line));
            out.push('\n');
        } else {
            out.push_str(&crate::security::scrub_secrets_unbounded(chunk));
        }
    }
    Ok(out)
}

/// Import a legacy extension session JSON file into `.champ/sessions/<id>.jsonl`.
pub fn import_session_file(
    workspace: &Path,
    import_path: &Path,
    session_id_override: Option<&str>,
) -> Result<String, String> {
    let raw = fs::read_to_string(import_path).map_err(|e| {
        format!(
            "failed to read import session {}: {e}",
            import_path.display()
        )
    })?;
    let parsed: Value = serde_json::from_str(&raw)
        .map_err(|e| format!("invalid import session JSON {}: {e}", import_path.display()))?;

    let messages_val = if let Some(arr) = parsed.as_array() {
        arr.clone()
    } else if let Some(arr) = parsed.get("messages").and_then(|v| v.as_array()) {
        arr.clone()
    } else {
        return Err("import session JSON must be an array or object with \"messages\"".into());
    };

    let candidate_id = session_id_override
        .map(str::to_string)
        .or_else(|| {
            parsed
                .get("id")
                .and_then(|v| v.as_str())
                .filter(|s| is_valid_session_id(s))
                .map(str::to_string)
        })
        .unwrap_or_else(|| {
            let ms = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis())
                .unwrap_or(0);
            format!("imported_{ms}")
        });
    if !is_valid_session_id(&candidate_id) {
        return Err(format!("invalid session id: {candidate_id}"));
    }

    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    let model = parsed
        .get("model")
        .and_then(|v| v.as_str())
        .unwrap_or("unknown");

    let header = json!({
        "v": 1,
        "kind": "header",
        "id": candidate_id,
        "createdAt": now_ms,
        "workspace": workspace.to_string_lossy(),
        "model": model,
        "mode": "agent"
    });
    let record = json!({
        "v": 1,
        "kind": "messages",
        "seq": 1,
        "at": now_ms,
        "messages": messages_val,
    });
    let body = format!("{header}\n{record}\n");
    let dir = match validated_sessions_dir(workspace)? {
        Some(d) => d,
        None => {
            let d = sessions_dir(workspace);
            fs::create_dir_all(&d).map_err(|e| format!("failed to create {}: {e}", d.display()))?;
            validated_sessions_dir(workspace)?
                .ok_or_else(|| format!("failed to resolve {}", d.display()))?
        }
    };
    let dest = dir.join(format!("{candidate_id}.jsonl"));
    if let Ok(meta) = fs::symlink_metadata(&dest) {
        if meta.file_type().is_symlink() || !meta.file_type().is_file() {
            return Err(format!(
                "session path is not a regular file: {}",
                dest.display()
            ));
        }
    }
    crate::security::write_atomic_secure(&dest, body.as_bytes(), true)?;
    // Re-validate containment after write (atomic rename may have replaced target).
    let _ = ensure_session_path_contained(workspace, &candidate_id, &dest)?;
    Ok(candidate_id)
}

pub fn delete_session(workspace: &Path, session_id: &str) -> Result<(), String> {
    if !is_valid_session_id(session_id) {
        return Err(format!("invalid session id: {session_id}"));
    }
    let path = resolve_session_path(workspace, session_id)?
        .ok_or_else(|| format!("session not found: {session_id}"))?;
    delete_session_from_path(workspace, session_id, &path)
}

/// Delete the exact validated file associated with a selected session row.
pub fn delete_session_from_path(
    workspace: &Path,
    session_id: &str,
    path: &Path,
) -> Result<(), String> {
    let _ = read_validated_session_file(workspace, session_id, path)?;
    crate::agent::contained_fs::ContainedPath::open_unlink(
        &crate::remote_ssh::effective_local_state_dir(workspace),
        &format!(".champ/sessions/{session_id}.jsonl"),
    )
    .and_then(|safe| safe.unlink_file())
    .map_err(|e| format!("delete session: {e}"))
}

pub const STALE_SESSION_AGE_MS: i64 = 7 * 24 * 60 * 60 * 1000;

pub fn is_timestamp_stale(last_activity_at: i64, now_ms: i64, max_age_ms: i64) -> bool {
    last_activity_at > 0 && now_ms.saturating_sub(last_activity_at) >= max_age_ms
}

pub fn is_session_stale(summary: &SessionSummary, now_ms: i64, max_age_ms: i64) -> bool {
    is_timestamp_stale(summary.last_activity_at, now_ms, max_age_ms)
}

pub fn list_stale_sessions(
    workspace: &Path,
    now_ms: i64,
    max_age_ms: i64,
) -> Result<Vec<SessionSummary>, String> {
    Ok(list_sessions(workspace)?
        .into_iter()
        .filter(|s| is_session_stale(s, now_ms, max_age_ms))
        .collect())
}

pub fn prune_stale_sessions(
    workspace: &Path,
    now_ms: i64,
    max_age_ms: i64,
) -> Result<usize, String> {
    let mut removed = 0usize;
    for s in list_stale_sessions(workspace, now_ms, max_age_ms)? {
        if delete_session_from_path(workspace, &s.id, &s.path).is_ok() {
            removed += 1;
        }
    }
    Ok(removed)
}

pub fn prune_empty_sessions(workspace: &Path) -> Result<String, String> {
    let mut removed = 0usize;
    for s in list_sessions(workspace)? {
        if s.messages == 0
            && s.checkpoints == 0
            && delete_session_from_path(workspace, &s.id, &s.path).is_ok()
        {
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
    fn pre_mutation_checkpoint_does_not_elide_session_messages() {
        let ws = tmp_ws("pre-mutation-resume");
        let dir = sessions_dir(&ws);
        let log = concat!(
            "{\"v\":1,\"kind\":\"header\",\"id\":\"sess-pm\",\"createdAt\":1000,\"workspace\":\"/ws\",\"model\":\"m1\"}\n",
            "{\"v\":1,\"kind\":\"messages\",\"seq\":1,\"at\":2000,\"messages\":[{\"role\":\"user\",\"content\":\"turn1\"},{\"role\":\"assistant\",\"content\":\"ok1\"}]}\n",
            "{\"v\":1,\"kind\":\"checkpoint\",\"seq\":2,\"at\":2500,\"upTo\":2,\"label\":\"pre-mutation\",\"summary\":\"Automatic pre-edit checkpoint\"}\n",
            "{\"v\":1,\"kind\":\"messages\",\"seq\":3,\"at\":3000,\"messages\":[{\"role\":\"user\",\"content\":\"turn2\"},{\"role\":\"assistant\",\"content\":\"ok2\"}]}\n",
        );
        fs::write(dir.join("sess-pm.jsonl"), log).unwrap();
        let messages = load_session_messages(&ws, "sess-pm").unwrap();
        assert_eq!(messages.len(), 4);
        let replay = load_session_replay(&ws, "sess-pm").unwrap();
        assert_eq!(replay.messages.len(), 4);
        assert!(replay.resume_system.is_none());
        let _ = fs::remove_dir_all(&ws);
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

    #[cfg(unix)]
    #[test]
    fn rejects_symlinked_sessions_directory_before_list_load_export_or_delete() {
        use std::os::unix::fs::symlink;

        let ws = tmp_ws("symlink-store");
        let external = tmp_ws("symlink-store-external");
        let external_log = concat!(
            "{\"v\":1,\"kind\":\"header\",\"id\":\"outside-1\",\"createdAt\":1000,\"workspace\":\"/outside\",\"model\":\"m1\"}\n",
            "{\"v\":1,\"kind\":\"messages\",\"seq\":1,\"at\":2000,\"messages\":[{\"role\":\"user\",\"content\":\"EXTERNAL_SESSION_SENTINEL\"}]}\n"
        );
        fs::write(sessions_dir(&external).join("outside-1.jsonl"), external_log).unwrap();
        fs::remove_dir_all(sessions_dir(&ws)).unwrap();
        symlink(sessions_dir(&external), sessions_dir(&ws)).unwrap();

        assert!(list_sessions(&ws).is_err());
        assert!(load_session_messages(&ws, "outside-1").is_err());
        assert!(export_session(&ws, "outside-1", false).is_err());
        assert!(delete_session(&ws, "outside-1").is_err());
        assert!(fs::read_to_string(sessions_dir(&external).join("outside-1.jsonl"))
            .unwrap()
            .contains("EXTERNAL_SESSION_SENTINEL"));

        let _ = fs::remove_dir_all(&ws);
        let _ = fs::remove_dir_all(&external);
    }

    #[cfg(unix)]
    #[test]
    fn rejects_symlinked_champ_directory() {
        use std::os::unix::fs::symlink;

        let ws = tmp_ws("symlink-champ");
        let external = tmp_ws("symlink-champ-external");
        fs::remove_dir_all(ws.join(".champ")).unwrap();
        symlink(external.join(".champ"), ws.join(".champ")).unwrap();

        assert!(list_sessions(&ws).is_err());
        assert!(load_session_messages(&ws, "missing").is_err());
        assert!(sessions_report(&ws).is_err());

        let _ = fs::remove_file(ws.join(".champ"));
        let _ = fs::remove_dir_all(&ws);
        let _ = fs::remove_dir_all(&external);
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
    fn session_identity_mismatch_duplicate_and_selected_row_resume_use_validated_path() {
        let ws = tmp_ws("identity-mismatch");
        let dir = sessions_dir(&ws);
        fs::write(
            dir.join("alpha.jsonl"),
            concat!(
                "{\"kind\":\"header\",\"id\":\"beta\"}\n",
                "{\"kind\":\"messages\",\"messages\":[{\"role\":\"user\",\"content\":\"wrong file\"}]}\n",
            ),
        )
        .unwrap();
        fs::write(
            dir.join("beta.jsonl"),
            concat!(
                "{\"kind\":\"header\",\"id\":\"beta\"}\n",
                "{\"kind\":\"messages\",\"messages\":[{\"role\":\"user\",\"content\":\"right file\"}]}\n",
            ),
        )
        .unwrap();

        let sessions = list_sessions(&ws).unwrap();
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].id, "beta");
        assert_eq!(
            fs::canonicalize(&sessions[0].path).unwrap(),
            fs::canonicalize(dir.join("beta.jsonl")).unwrap()
        );
        assert_eq!(
            load_session_messages(&ws, &sessions[0].id).unwrap()[0]["content"],
            "right file"
        );
        let replay =
            load_session_replay_from_path(&ws, &sessions[0].id, &sessions[0].path).unwrap();
        assert_eq!(replay.messages[0]["content"], "right file");

        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn session_identity_skips_missing_and_invalid_headers() {
        let ws = tmp_ws("identity-invalid");
        let dir = sessions_dir(&ws);
        fs::write(dir.join("missing.jsonl"), "{\"kind\":\"messages\"}\n").unwrap();
        fs::write(
            dir.join("invalid.jsonl"),
            "{\"kind\":\"header\",\"id\":\"../outside\"}\n",
        )
        .unwrap();

        assert!(list_sessions(&ws).unwrap().is_empty());
        let _ = fs::remove_dir_all(&ws);
    }

    #[cfg(unix)]
    #[test]
    fn session_identity_skips_symlinked_session_files() {
        let ws = tmp_ws("identity-symlink");
        let dir = sessions_dir(&ws);
        let target = dir.join("target.txt");
        let link = dir.join("linked.jsonl");
        fs::write(&target, "{\"kind\":\"header\",\"id\":\"linked\"}\n").unwrap();
        std::os::unix::fs::symlink(&target, &link).unwrap();

        assert!(list_sessions(&ws).unwrap().is_empty());
        assert!(load_session_messages(&ws, "linked").is_err());
        assert!(link.exists());

        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn session_discovery_respects_entry_budget_and_reports_omissions() {
        let ws = tmp_ws("discovery-entry-budget");
        let dir = sessions_dir(&ws);
        for id in ["sess-a", "sess-b", "sess-c"] {
            fs::write(
                dir.join(format!("{id}.jsonl")),
                format!("{{\"kind\":\"header\",\"id\":\"{id}\",\"createdAt\":1}}\n"),
            )
            .unwrap();
        }

        let discovery = discover_sessions_bounded(
            &ws,
            SessionDiscoveryBudget {
                max_entries: 2,
                max_bytes: 4096,
                max_entry_bytes: 4096,
            },
        )
        .unwrap();

        assert_eq!(discovery.sessions.len(), 2);
        assert_eq!(discovery.omitted_entries, 1);
        assert_eq!(discovery.oversized_entries, 0);
        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn session_discovery_respects_total_byte_budget() {
        let ws = tmp_ws("discovery-total-byte-budget");
        let dir = sessions_dir(&ws);
        for id in ["sess-a", "sess-b"] {
            fs::write(
                dir.join(format!("{id}.jsonl")),
                format!("{{\"kind\":\"header\",\"id\":\"{id}\",\"createdAt\":1}}\n"),
            )
            .unwrap();
        }
        let one_entry_bytes = fs::metadata(dir.join("sess-a.jsonl")).unwrap().len();

        let discovery = discover_sessions_bounded(
            &ws,
            SessionDiscoveryBudget {
                max_entries: 10,
                max_bytes: one_entry_bytes,
                max_entry_bytes: 4096,
            },
        )
        .unwrap();

        assert_eq!(discovery.sessions.len(), 1);
        assert_eq!(discovery.omitted_entries, 1);
        assert_eq!(discovery.bytes_read, one_entry_bytes);
        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn session_discovery_charges_invalid_utf8_bytes_before_scanning_next_file() {
        let ws = tmp_ws("discovery-invalid-utf8-budget");
        let dir = sessions_dir(&ws);
        let invalid_log = b"{\"kind\":\"header\",\"id\":\"sess-invalid\",\"createdAt\":1}\n\xff";
        fs::write(dir.join("a-invalid.jsonl"), invalid_log).unwrap();
        fs::write(
            dir.join("b-valid.jsonl"),
            "{\"kind\":\"header\",\"id\":\"sess-valid\",\"createdAt\":2}\n",
        )
        .unwrap();

        let discovery = discover_sessions_bounded(
            &ws,
            SessionDiscoveryBudget {
                max_entries: 10,
                max_bytes: invalid_log.len() as u64,
                max_entry_bytes: 4096,
            },
        )
        .unwrap();

        assert!(discovery.sessions.is_empty());
        assert_eq!(discovery.invalid_entries, 1);
        assert_eq!(discovery.omitted_entries, 1);
        assert_eq!(discovery.bytes_read, invalid_log.len() as u64);
        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn session_discovery_skips_large_jsonl_and_reports_byte_budget_usage() {
        let ws = tmp_ws("discovery-byte-budget");
        let dir = sessions_dir(&ws);
        fs::write(
            dir.join("small.jsonl"),
            "{\"kind\":\"header\",\"id\":\"sess-small\",\"createdAt\":1}\n",
        )
        .unwrap();
        let large_log = format!(
            "{{\"kind\":\"header\",\"id\":\"sess-large\",\"createdAt\":2}}\n{{\"kind\":\"messages\",\"messages\":[{{\"role\":\"user\",\"content\":\"{}\"}}]}}\n",
            "x".repeat(4096)
        );
        fs::write(dir.join("large.jsonl"), large_log).unwrap();

        let discovery = discover_sessions_bounded(
            &ws,
            SessionDiscoveryBudget {
                max_entries: 10,
                max_bytes: 2048,
                max_entry_bytes: 1024,
            },
        )
        .unwrap();

        assert_eq!(discovery.sessions.len(), 1);
        assert_eq!(discovery.sessions[0].id, "sess-small");
        assert_eq!(discovery.oversized_entries, 1);
        assert_eq!(discovery.omitted_entries, 0);
        assert!(discovery.bytes_read <= 2048);
        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn session_identity_resume_rejects_mismatched_selected_file() {
        let ws = tmp_ws("identity-resume");
        let dir = sessions_dir(&ws);
        fs::write(
            dir.join("alpha.jsonl"),
            concat!(
                "{\"kind\":\"header\",\"id\":\"beta\"}\n",
                "{\"kind\":\"messages\",\"messages\":[{\"role\":\"user\",\"content\":\"wrong file\"}]}\n",
            ),
        )
        .unwrap();
        fs::write(
            dir.join("beta.jsonl"),
            "{\"kind\":\"header\",\"id\":\"beta\"}\n",
        )
        .unwrap();

        let error = load_session_messages(&ws, "alpha").unwrap_err();
        assert!(error.contains("does not match"));
        assert_eq!(
            load_session_messages(&ws, "beta").unwrap(),
            Vec::<Value>::new()
        );

        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn session_identity_delete_rejects_mismatched_selected_file() {
        let ws = tmp_ws("identity-delete");
        let dir = sessions_dir(&ws);
        fs::write(
            dir.join("alpha.jsonl"),
            "{\"kind\":\"header\",\"id\":\"beta\"}\n",
        )
        .unwrap();

        let error = delete_session(&ws, "alpha").unwrap_err();
        assert!(error.contains("does not match"));
        assert!(dir.join("alpha.jsonl").exists());

        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn session_identity_selected_row_delete_uses_its_validated_path() {
        let ws = tmp_ws("identity-selected-delete");
        let dir = sessions_dir(&ws);
        fs::write(
            dir.join("alpha.jsonl"),
            "{\"kind\":\"header\",\"id\":\"beta\"}\n",
        )
        .unwrap();
        fs::write(
            dir.join("beta.jsonl"),
            "{\"kind\":\"header\",\"id\":\"beta\"}\n",
        )
        .unwrap();
        let row = list_sessions(&ws).unwrap().remove(0);

        delete_session_from_path(&ws, &row.id, &row.path).unwrap();

        assert!(!row.path.exists());
        assert!(dir.join("alpha.jsonl").exists());

        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn session_discovery_reports_invalid_jsonl_entries() {
        let ws = tmp_ws("discovery-invalid");
        let dir = sessions_dir(&ws);
        fs::write(dir.join("headerless.jsonl"), "{\"kind\":\"messages\"}\n").unwrap();
        fs::write(
            dir.join("invalid-id.jsonl"),
            "{\"kind\":\"header\",\"id\":\"../outside\",\"createdAt\":1}\n",
        )
        .unwrap();

        let discovery = discover_sessions_bounded(
            &ws,
            SessionDiscoveryBudget {
                max_entries: 10,
                max_bytes: 4096,
                max_entry_bytes: 4096,
            },
        )
        .unwrap();

        assert!(discovery.sessions.is_empty());
        assert_eq!(discovery.invalid_entries, 2);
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
        assert_eq!(msgs[0].get("content").and_then(|c| c.as_str()), Some("a"));
        assert_eq!(msgs[2].get("content").and_then(|c| c.as_str()), Some("c"));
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
        assert_eq!(msgs[0].get("content").and_then(|c| c.as_str()), Some("new"));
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
        let tc = msgs[0]
            .get("tool_calls")
            .and_then(|t| t.as_array())
            .unwrap();
        assert_eq!(
            tc[0]
                .get("function")
                .and_then(|f| f.get("name"))
                .and_then(|n| n.as_str()),
            Some("read_file")
        );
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
            "{\"v\":1,\"kind\":\"messages\",\"seq\":2,\"at\":3,\"messages\":[{\"role\":\"tool\",\"toolCallId\":\"stray\",\"content\":\"orphan-result\"},{\"role\":\"user\",\"content\":\"recovered\"}]}\n",
        );
        fs::write(dir.join("sess-bad.jsonl"), log).unwrap();
        let msgs = load_session_messages(&ws, "sess-bad").unwrap();
        assert_eq!(msgs.len(), 2);
        assert_eq!(msgs[0]["content"], "first");
        assert_eq!(msgs[1]["content"], "recovered");
        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn stale_session_detection_and_prune_respect_7_day_threshold() {
        let ws = tmp_ws("stale-7d");
        let dir = sessions_dir(&ws);
        let now_ms: i64 = 1_700_000_000_000;
        let eight_days_ago = now_ms - (8 * 24 * 60 * 60 * 1000);
        let six_days_ago = now_ms - (6 * 24 * 60 * 60 * 1000);

        fs::write(
            dir.join("old-sess.jsonl"),
            format!(
                "{{\"v\":1,\"kind\":\"header\",\"id\":\"old-sess\",\"createdAt\":{eight_days_ago},\"workspace\":\"/ws\"}}\n"
            ),
        )
        .unwrap();
        fs::write(
            dir.join("fresh-sess.jsonl"),
            format!(
                "{{\"v\":1,\"kind\":\"header\",\"id\":\"fresh-sess\",\"createdAt\":{six_days_ago},\"workspace\":\"/ws\"}}\n"
            ),
        )
        .unwrap();

        let stale = list_stale_sessions(&ws, now_ms, STALE_SESSION_AGE_MS).unwrap();
        assert_eq!(stale.len(), 1);
        assert_eq!(stale[0].id, "old-sess");

        let removed = prune_stale_sessions(&ws, now_ms, STALE_SESSION_AGE_MS).unwrap();
        assert_eq!(removed, 1);

        let remaining = list_sessions(&ws).unwrap();
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].id, "fresh-sess");
        let _ = fs::remove_dir_all(&ws);
    }
}
