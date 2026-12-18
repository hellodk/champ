use std::path::Path;

use crate::session::{is_valid_session_id, sessions_dir};

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

pub fn append_agent_turn(
    workspace: &Path,
    session_id: Option<&str>,
    model: &str,
    user: &str,
    assistant: &str,
) -> Result<(), String> {
    let id = session_id
        .filter(|s| is_valid_session_id(s))
        .map(str::to_string)
        .unwrap_or_else(|| format!("rust_{}", now_ms()));
    let dir = sessions_dir(workspace);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let path = dir.join(format!("{id}.jsonl"));
    let new_file = !path.exists();
    if new_file {
        let header = serde_json::json!({
            "v": 1,
            "kind": "header",
            "id": id,
            "createdAt": now_ms(),
            "workspace": workspace.to_string_lossy(),
            "model": model,
            "mode": "agent"
        });
        crate::security::append_line_no_symlink(&path, &header.to_string())?;
    }
    let seq = count_records(&path).unwrap_or(0) + 1;
    let record = serde_json::json!({
        "v": 1,
        "kind": "messages",
        "seq": seq,
        "at": now_ms(),
        "messages": [
            {"role": "user", "content": user},
            {"role": "assistant", "content": assistant}
        ]
    });
    crate::security::append_line_no_symlink(&path, &record.to_string())?;
    Ok(())
}

pub fn append_checkpoint(
    workspace: &Path,
    session_id: &str,
    label: &str,
    summary: &str,
) -> Result<(), String> {
    if !is_valid_session_id(session_id) {
        return Err(format!("invalid session id: {session_id}"));
    }
    let dir = sessions_dir(workspace);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let path = dir.join(format!("{session_id}.jsonl"));
    let total_messages = count_total_messages(&path);
    let seq = count_records(&path).unwrap_or(0) + 1;
    let new_file = !path.exists();
    if new_file {
        let header = serde_json::json!({
            "v": 1,
            "kind": "header",
            "id": session_id,
            "createdAt": now_ms(),
            "workspace": workspace.to_string_lossy(),
            "model": "unknown",
            "mode": "agent"
        });
        crate::security::append_line_no_symlink(&path, &header.to_string())?;
    }
    let record = serde_json::json!({
        "v": 1,
        "kind": "checkpoint",
        "seq": seq,
        "at": now_ms(),
        "upTo": total_messages,
        "label": label,
        "summary": summary
    });
    crate::security::append_line_no_symlink(&path, &record.to_string())?;
    Ok(())
}

fn count_total_messages(path: &Path) -> usize {
    let Ok(text) = std::fs::read_to_string(path) else {
        return 0;
    };
    let mut total = 0usize;
    for line in text.lines() {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(line.trim()) else {
            continue;
        };
        if v.get("kind").and_then(|k| k.as_str()) == Some("messages") {
            total += v
                .get("messages")
                .and_then(|m| m.as_array())
                .map(|a| a.len())
                .unwrap_or(0);
        }
    }
    total
}

fn count_records(path: &Path) -> Result<usize, String> {
    let text = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
    Ok(text
        .lines()
        .filter(|l| l.contains("\"kind\":\"messages\"") || l.contains("\"kind\": \"messages\""))
        .count())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn append_creates_jsonl() {
        let ws = std::env::temp_dir().join(format!("champ-slog-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&ws);
        std::fs::create_dir_all(&ws).unwrap();
        append_agent_turn(&ws, Some("s1"), "m", "hi", "hello").unwrap();
        let p = sessions_dir(&ws).join("s1.jsonl");
        assert!(p.exists());
        let _ = std::fs::remove_dir_all(ws);
    }
}