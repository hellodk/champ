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
    append_checkpoint_with_file_id(workspace, session_id, label, summary, None)
}

pub fn append_checkpoint_with_file_id(
    workspace: &Path,
    session_id: &str,
    label: &str,
    summary: &str,
    file_checkpoint_id: Option<&str>,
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
    let mut record = serde_json::json!({
        "v": 1,
        "kind": "checkpoint",
        "seq": seq,
        "at": now_ms(),
        "upTo": total_messages,
        "label": label,
        "summary": summary
    });
    if let Some(fid) = file_checkpoint_id {
        record["fileCheckpointId"] = serde_json::Value::String(fid.to_string());
    }
    crate::security::append_line_no_symlink(&path, &record.to_string())?;
    Ok(())
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct FileSnapshotEntry {
    pub path: String,
    pub existed: bool,
    pub before_content: Option<String>,
    pub after_sha256: Option<String>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct FileCheckpointRecord {
    pub id: String,
    pub created_at: i64,
    pub entries: Vec<FileSnapshotEntry>,
}

fn checkpoints_file(workspace: &Path, session_id: &str) -> Result<std::path::PathBuf, String> {
    if !is_valid_session_id(session_id) {
        return Err(format!("invalid session id: {session_id}"));
    }
    Ok(workspace
        .join(".champ")
        .join("checkpoints")
        .join(format!("{session_id}.json")))
}

pub fn load_file_checkpoints(
    workspace: &Path,
    session_id: &str,
) -> Result<Vec<FileCheckpointRecord>, String> {
    let path = checkpoints_file(workspace, session_id)?;
    let Ok(raw) = std::fs::read_to_string(&path) else {
        return Ok(Vec::new());
    };
    serde_json::from_str(&raw).map_err(|e| format!("corrupt checkpoint store: {e}"))
}

pub fn create_file_checkpoint(
    workspace: &Path,
    session_id: &str,
    rel_paths: &[String],
) -> Result<String, String> {
    let mut records = load_file_checkpoints(workspace, session_id)?;
    let id = format!("fcp-{}-{}", now_ms(), crate::security::random_hex(4));
    let mut entries = Vec::new();
    for rel in rel_paths {
        let Ok(abs) = crate::agent::tools::resolve_in_workspace_for_write(workspace, rel) else {
            continue;
        };
        let existed = abs.exists();
        let before_content = if existed {
            std::fs::read_to_string(&abs).ok()
        } else {
            None
        };
        entries.push(FileSnapshotEntry {
            path: rel.clone(),
            existed,
            before_content,
            after_sha256: None,
        });
    }
    records.push(FileCheckpointRecord {
        id: id.clone(),
        created_at: now_ms(),
        entries,
    });
    let path = checkpoints_file(workspace, session_id)?;
    let json = serde_json::to_string_pretty(&records).map_err(|e| e.to_string())?;
    crate::security::write_atomic_secure(&path, json.as_bytes(), true)?;
    Ok(id)
}

pub fn record_post_checkpoint_hashes(
    workspace: &Path,
    session_id: &str,
    cp_id: &str,
) -> Result<(), String> {
    let mut records = load_file_checkpoints(workspace, session_id)?;
    let Some(rec) = records.iter_mut().find(|r| r.id == cp_id) else {
        return Ok(());
    };
    for entry in &mut rec.entries {
        let Ok(abs) = crate::agent::tools::resolve_in_workspace_for_write(workspace, &entry.path)
        else {
            continue;
        };
        entry.after_sha256 = std::fs::read(&abs)
            .ok()
            .map(|b| crate::index_cmd::sha256_hex(&b));
    }
    let path = checkpoints_file(workspace, session_id)?;
    let json = serde_json::to_string_pretty(&records).map_err(|e| e.to_string())?;
    crate::security::write_atomic_secure(&path, json.as_bytes(), true)
}

pub fn restore_file_checkpoint(
    workspace: &Path,
    session_id: &str,
    cp_id: Option<&str>,
) -> Result<Vec<String>, String> {
    let records = load_file_checkpoints(workspace, session_id)?;
    let target = if let Some(id) = cp_id {
        records
            .iter()
            .find(|r| r.id == id)
            .ok_or_else(|| format!("checkpoint not found: {id}"))?
    } else {
        records
            .last()
            .ok_or_else(|| "no checkpoints recorded for this session".to_string())?
    };
    let mut restored = Vec::new();
    for entry in &target.entries {
        let abs = crate::agent::tools::resolve_in_workspace_for_write(workspace, &entry.path)?;
        if entry.existed {
            if let Some(content) = &entry.before_content {
                crate::security::write_atomic_secure(&abs, content.as_bytes(), false)?;
                restored.push(entry.path.clone());
            }
        } else if abs.exists() {
            std::fs::remove_file(&abs).map_err(|e| e.to_string())?;
            restored.push(entry.path.clone());
        }
    }
    Ok(restored)
}

pub fn truncate_session_to_turn_count(
    workspace: &Path,
    session_id: &str,
    keep_messages: usize,
) -> Result<(), String> {
    if !is_valid_session_id(session_id) {
        return Err(format!("invalid session id: {session_id}"));
    }
    let path = sessions_dir(workspace).join(format!("{session_id}.jsonl"));
    let Ok(raw) = std::fs::read_to_string(&path) else {
        return Ok(());
    };
    let mut out = Vec::new();
    let mut seen_msgs = 0usize;
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(v) = serde_json::from_str::<serde_json::Value>(trimmed) else {
            continue;
        };
        if v.get("kind").and_then(|k| k.as_str()) == Some("messages") {
            let count = v
                .get("messages")
                .and_then(|m| m.as_array())
                .map(|a| a.len())
                .unwrap_or(0);
            if seen_msgs >= keep_messages {
                continue;
            }
            seen_msgs += count;
        }
        out.push(trimmed.to_string());
    }
    let body = if out.is_empty() {
        String::new()
    } else {
        out.join("\n") + "\n"
    };
    crate::security::write_atomic_secure(&path, body.as_bytes(), true)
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

    #[test]
    fn file_checkpoint_restores_modified_and_removes_created_files() {
        let ws = std::env::temp_dir().join(format!("champ-cp-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&ws);
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::write(ws.join("a.txt"), "before").unwrap();
        let cp = create_file_checkpoint(
            &ws,
            "s-cp",
            &["a.txt".into(), "new.txt".into()],
        )
        .unwrap();
        std::fs::write(ws.join("a.txt"), "after").unwrap();
        std::fs::write(ws.join("new.txt"), "created").unwrap();
        record_post_checkpoint_hashes(&ws, "s-cp", &cp).unwrap();

        let restored = restore_file_checkpoint(&ws, "s-cp", Some(&cp)).unwrap();
        assert_eq!(restored.len(), 2);
        assert_eq!(std::fs::read_to_string(ws.join("a.txt")).unwrap(), "before");
        assert!(!ws.join("new.txt").exists());

        // Corrupt checkpoint JSON errors cleanly without panicking or mutating files
        std::fs::write(ws.join(".champ/checkpoints/s-cp.json"), "{truncated").unwrap();
        let err = restore_file_checkpoint(&ws, "s-cp", None).unwrap_err();
        assert!(err.contains("corrupt checkpoint store"));
        let _ = std::fs::remove_dir_all(&ws);
    }
}