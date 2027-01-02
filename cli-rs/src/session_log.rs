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
    append_agent_turn_with_tools(workspace, session_id, model, user, assistant, &[])
}

/// Append a completed agent turn while preserving tool-call trace entries for debugging.
pub fn append_agent_turn_with_tools(
    workspace: &Path,
    session_id: Option<&str>,
    model: &str,
    user: &str,
    assistant: &str,
    tool_trace: &[serde_json::Value],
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
    let mut messages = vec![serde_json::json!({"role": "user", "content": user})];
    for entry in tool_trace {
        messages.push(entry.clone());
    }
    messages.push(serde_json::json!({"role": "assistant", "content": assistant}));
    let record = serde_json::json!({
        "v": 1,
        "kind": "messages",
        "seq": seq,
        "at": now_ms(),
        "messages": messages
    });
    crate::security::append_line_no_symlink(&path, &record.to_string())?;
    // Live-sync into the transactional SQLite session store (WAL + FTS5 + /fork).
    if let Ok(store) = crate::storage::open_workspace_store(workspace) {
        use crate::storage::SessionStore as _;
        let title_hint = user
            .lines()
            .next()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.chars().take(80).collect::<String>());
        let _ = store.upsert_session(&id, title_hint.as_deref(), None, Some(model));
        let turn_id = format!("turn-{seq}");
        let _ = store.append_messages(&id, &turn_id, &messages);
    }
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
    if let Ok(store) = crate::storage::open_workspace_store(workspace) {
        use crate::storage::SessionStore as _;
        let _ = store.upsert_session(session_id, None, None, None);
        let cp_id = format!("cp-{seq}");
        let _ = store.create_checkpoint(
            session_id,
            &cp_id,
            total_messages as i64,
            summary,
            file_checkpoint_id,
        );
    }
    Ok(())
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct FileSnapshotEntry {
    pub path: String,
    pub existed: bool,
    pub before_content: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before_content_b64: Option<String>,
    pub after_sha256: Option<String>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct FileCheckpointRecord {
    pub id: String,
    pub created_at: i64,
    pub entries: Vec<FileSnapshotEntry>,
    /// 1-based index of the user turn when this checkpoint was taken (for `/rewind`).
    #[serde(default)]
    pub user_turn_index: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git_shadow_tree: Option<String>,
}

/// Capture an isolated shadow-git tree snapshot (`git write-tree`) of the entire workspace
/// without touching the user's real `.git/index`, `.git/HEAD`, or commit history.
pub fn create_git_shadow_snapshot(workspace: &Path) -> Option<String> {
    if !workspace.join(".git").exists() {
        return None;
    }
    let state_root = checkpoint_state_root(workspace).ok()?;
    let shadow_dir = state_root.join(".champ").join("shadow-git");
    if !shadow_dir.join("HEAD").exists() {
        std::fs::create_dir_all(&shadow_dir).ok()?;
        let init = std::process::Command::new("git")
            .args(["init", "--bare", "--quiet"])
            .arg(&shadow_dir)
            .output()
            .ok()?;
        if !init.status.success() {
            return None;
        }
    }
    let tmp_index = shadow_dir.join(format!(
        "idx-{}-{}",
        std::process::id(),
        crate::security::random_hex(6)
    ));
    let _ = std::fs::remove_file(&tmp_index);

    let add = std::process::Command::new("git")
        .env("GIT_DIR", &shadow_dir)
        .env("GIT_WORK_TREE", workspace)
        .env("GIT_INDEX_FILE", &tmp_index)
        .args(["add", "-A", "--", ".", ":(exclude).champ", ":(exclude).git"])
        .current_dir(workspace)
        .output()
        .ok();
    let tree_out = if add.as_ref().is_some_and(|o| o.status.success()) {
        std::process::Command::new("git")
            .env("GIT_DIR", &shadow_dir)
            .env("GIT_WORK_TREE", workspace)
            .env("GIT_INDEX_FILE", &tmp_index)
            .args(["write-tree"])
            .current_dir(workspace)
            .output()
            .ok()
    } else {
        None
    };
    let _ = std::fs::remove_file(&tmp_index);
    let out = tree_out?;
    if !out.status.success() {
        return None;
    }
    let sha = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if sha.len() >= 40 && sha.chars().all(|c| c.is_ascii_hexdigit()) {
        Some(sha)
    } else {
        None
    }
}

/// Restore the workspace working tree to a previously captured shadow-git tree SHA.
/// Removes files created after the snapshot (excluding `.git/` and `.champ/`) and restores
/// modified/deleted files without modifying the user's real `.git` index or history.
pub fn restore_git_shadow_snapshot(
    workspace: &Path,
    tree_sha: &str,
) -> Result<Vec<String>, String> {
    if tree_sha.len() < 40 || !tree_sha.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(format!("invalid git shadow tree sha: {tree_sha}"));
    }
    let state_root = checkpoint_state_root(workspace)?;
    let shadow_dir = state_root.join(".champ").join("shadow-git");
    if !shadow_dir.join("HEAD").exists() {
        return Err("shadow git store missing for checkpoint restore".into());
    }
    let ls = std::process::Command::new("git")
        .env("GIT_DIR", &shadow_dir)
        .args(["ls-tree", "-r", "--name-only", "-z", tree_sha])
        .output()
        .map_err(|e| format!("shadow git ls-tree failed: {e}"))?;
    if !ls.status.success() {
        return Err(format!(
            "shadow git ls-tree failed: {}",
            String::from_utf8_lossy(&ls.stderr).trim()
        ));
    }
    let snapshot_files: std::collections::HashSet<String> = ls
        .stdout
        .split(|&b| b == 0)
        .filter(|s| !s.is_empty())
        .map(|s| String::from_utf8_lossy(s).to_string())
        .collect();

    let mut touched = Vec::new();
    let ws_canon = workspace
        .canonicalize()
        .map_err(|e| format!("workspace canonicalize failed: {e}"))?;
    for entry in walkdir::WalkDir::new(&ws_canon)
        .into_iter()
        .filter_entry(|e| {
            if e.depth() == 0 {
                return true;
            }
            let name = e.file_name().to_string_lossy();
            name != ".git" && name != ".champ"
        })
        .flatten()
    {
        if !entry.file_type().is_file() && !entry.file_type().is_symlink() {
            continue;
        }
        let Ok(rel_path) = entry.path().strip_prefix(&ws_canon) else {
            continue;
        };
        let rel = rel_path.to_string_lossy().replace('\\', "/");
        if !snapshot_files.contains(&rel) && std::fs::remove_file(entry.path()).is_ok() {
            touched.push(rel);
        }
    }

    let tmp_index = shadow_dir.join(format!(
        "restore-{}-{}",
        std::process::id(),
        crate::security::random_hex(6)
    ));
    let _ = std::fs::remove_file(&tmp_index);
    let read_tree = std::process::Command::new("git")
        .env("GIT_DIR", &shadow_dir)
        .env("GIT_WORK_TREE", workspace)
        .env("GIT_INDEX_FILE", &tmp_index)
        .args(["read-tree", tree_sha])
        .current_dir(workspace)
        .output()
        .map_err(|e| format!("shadow git read-tree failed: {e}"))?;
    if !read_tree.status.success() {
        let _ = std::fs::remove_file(&tmp_index);
        return Err(format!(
            "shadow git read-tree failed: {}",
            String::from_utf8_lossy(&read_tree.stderr).trim()
        ));
    }
    let co = std::process::Command::new("git")
        .env("GIT_DIR", &shadow_dir)
        .env("GIT_WORK_TREE", workspace)
        .env("GIT_INDEX_FILE", &tmp_index)
        .args(["checkout-index", "-a", "-f"])
        .current_dir(workspace)
        .output()
        .map_err(|e| format!("shadow git checkout-index failed: {e}"))?;
    let _ = std::fs::remove_file(&tmp_index);
    if !co.status.success() {
        return Err(format!(
            "shadow git checkout-index failed: {}",
            String::from_utf8_lossy(&co.stderr).trim()
        ));
    }
    for f in snapshot_files {
        touched.push(f);
    }
    touched.sort();
    touched.dedup();
    Ok(touched)
}

pub(crate) fn checkpoint_state_root(workspace: &Path) -> Result<std::path::PathBuf, String> {
    crate::remote_ssh::effective_local_state_dir(workspace)
        .canonicalize()
        .map_err(|e| format!("checkpoint state error: {e}"))
}

fn checkpoints_file(workspace: &Path, session_id: &str) -> Result<std::path::PathBuf, String> {
    if !is_valid_session_id(session_id) {
        return Err(format!("invalid session id: {session_id}"));
    }
    Ok(checkpoint_state_root(workspace)?
        .join(".champ")
        .join("checkpoints")
        .join(format!("{session_id}.json")))
}

pub(crate) fn ensure_checkpoint_path_under_root(root: &Path, path: &Path) -> Result<(), String> {
    let rel = path.strip_prefix(root).map_err(|_| {
        format!(
            "checkpoint path escapes state directory: {}",
            path.display()
        )
    })?;
    let mut current = root.to_path_buf();
    for component in rel.components() {
        current.push(component);
        match std::fs::symlink_metadata(&current) {
            Ok(meta) if meta.file_type().is_symlink() => {
                return Err(format!(
                    "refusing symlinked checkpoint store: {}",
                    current.display()
                ));
            }
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("failed to inspect checkpoint store: {e}")),
        }
    }
    Ok(())
}

pub fn load_file_checkpoints(
    workspace: &Path,
    session_id: &str,
) -> Result<Vec<FileCheckpointRecord>, String> {
    let path = checkpoints_file(workspace, session_id)?;
    let root = checkpoint_state_root(workspace)?;
    ensure_checkpoint_path_under_root(&root, &path)?;
    match std::fs::symlink_metadata(&path) {
        Ok(meta) if meta.file_type().is_symlink() => {
            return Err(format!(
                "refusing symlinked checkpoint store: {}",
                path.display()
            ));
        }
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(format!("failed to inspect checkpoint store: {e}")),
    }
    let raw = match std::fs::read_to_string(&path) {
        Ok(s) => s,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(format!("failed to read checkpoint store: {e}")),
    };
    serde_json::from_str(&raw).map_err(|e| format!("corrupt checkpoint store: {e}"))
}

fn checkpoints_lock_file(workspace: &Path, session_id: &str) -> Result<std::path::PathBuf, String> {
    if !is_valid_session_id(session_id) {
        return Err(format!("invalid session id: {session_id}"));
    }
    Ok(checkpoint_state_root(workspace)?
        .join(".champ")
        .join("checkpoints")
        .join(format!(".{session_id}.lock")))
}

fn acquire_checkpoint_lock(
    workspace: &Path,
    session_id: &str,
    exclusive: bool,
) -> Result<crate::file_lock::AdvisoryFileLock, String> {
    let root = checkpoint_state_root(workspace)?;
    let lock_path = checkpoints_lock_file(workspace, session_id)?;
    crate::file_lock::AdvisoryFileLock::acquire_under(&root, &lock_path, exclusive)
}

pub fn create_file_checkpoint(
    workspace: &Path,
    session_id: &str,
    rel_paths: &[String],
) -> Result<String, String> {
    let _lock = acquire_checkpoint_lock(workspace, session_id, true)?;
    let mut records = load_file_checkpoints(workspace, session_id)?;
    let id = format!("fcp-{}-{}", now_ms(), crate::security::random_hex(4));
    let mut entries = Vec::new();
    for rel in rel_paths {
        let Ok(abs) = crate::agent::tools::resolve_in_workspace_for_write(workspace, rel) else {
            continue;
        };
        let existed = abs.exists();
        let (before_content, before_content_b64) = if existed {
            let bytes =
                std::fs::read(&abs).map_err(|e| format!("failed to snapshot {}: {e}", rel))?;
            match String::from_utf8(bytes) {
                Ok(text) => (Some(text), None),
                Err(err) => (None, Some(encode_base64(&err.into_bytes()))),
            }
        } else {
            (None, None)
        };
        entries.push(FileSnapshotEntry {
            path: rel.clone(),
            existed,
            before_content,
            before_content_b64,
            after_sha256: None,
        });
    }
    records.push(FileCheckpointRecord {
        id: id.clone(),
        created_at: now_ms(),
        entries,
        user_turn_index: 0,
        git_shadow_tree: create_git_shadow_snapshot(workspace),
    });
    let path = checkpoints_file(workspace, session_id)?;
    let json = serde_json::to_string_pretty(&records).map_err(|e| e.to_string())?;
    let root = checkpoint_state_root(workspace)?;
    crate::security::write_atomic_secure_bytes_under(&root, &path, json.as_bytes(), true)?;
    Ok(id)
}

pub fn record_post_checkpoint_hashes(
    workspace: &Path,
    session_id: &str,
    cp_id: &str,
) -> Result<(), String> {
    let _lock = acquire_checkpoint_lock(workspace, session_id, true)?;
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
    let root = checkpoint_state_root(workspace)?;
    crate::security::write_atomic_secure_bytes_under(&root, &path, json.as_bytes(), true)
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
    let ws_canon = workspace.canonicalize().map_err(|e| e.to_string())?;
    let mut restored = Vec::new();
    for entry in &target.entries {
        let abs = crate::agent::tools::resolve_in_workspace_for_write(workspace, &entry.path)?;
        if entry.existed {
            if let Some(b64) = &entry.before_content_b64 {
                let bytes = decode_base64(b64)
                    .map_err(|e| format!("corrupt binary snapshot for {}: {e}", entry.path))?;
                crate::security::write_atomic_secure_bytes_under(&ws_canon, &abs, &bytes, false)?;
                restored.push(entry.path.clone());
            } else if let Some(content) = &entry.before_content {
                crate::security::write_atomic_secure_bytes_under(
                    &ws_canon,
                    &abs,
                    content.as_bytes(),
                    false,
                )?;
                restored.push(entry.path.clone());
            } else {
                return Err(format!(
                    "checkpoint entry {} is missing snapshot content",
                    entry.path
                ));
            }
        } else if abs.exists() {
            std::fs::remove_file(&abs).map_err(|e| e.to_string())?;
            restored.push(entry.path.clone());
        }
    }
    Ok(restored)
}

/// Truncate a session JSONL log to at most `keep_turns` recorded user/assistant turns.
/// Turns are counted by `"role": "user"` boundaries inside `"kind": "messages"` records,
/// and any `"checkpoint"` records beyond the kept messages are also dropped.
pub fn truncate_session_to_turn_count(
    workspace: &Path,
    session_id: &str,
    keep_turns: usize,
) -> Result<(), String> {
    if !is_valid_session_id(session_id) {
        return Err(format!("invalid session id: {session_id}"));
    }
    let path = sessions_dir(workspace).join(format!("{session_id}.jsonl"));
    let Ok(raw) = std::fs::read_to_string(&path) else {
        return Ok(());
    };
    let mut out = Vec::new();
    let mut turns_seen = 0usize;
    let mut kept_messages = 0usize;
    let mut truncated = false;
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(mut v) = serde_json::from_str::<serde_json::Value>(trimmed) else {
            continue;
        };
        let kind = v.get("kind").and_then(|k| k.as_str()).unwrap_or("");
        match kind {
            "header" => {
                out.push(trimmed.to_string());
            }
            "messages" => {
                if truncated || keep_turns == 0 {
                    truncated = true;
                    continue;
                }
                let Some(arr) = v.get("messages").and_then(|m| m.as_array()) else {
                    continue;
                };
                let orig_len = arr.len();
                let mut kept = Vec::with_capacity(orig_len);
                for msg in arr {
                    let is_user = msg.get("role").and_then(|r| r.as_str()) == Some("user");
                    if is_user {
                        if turns_seen >= keep_turns {
                            truncated = true;
                            break;
                        }
                        turns_seen += 1;
                    }
                    kept.push(msg.clone());
                }
                if !kept.is_empty() {
                    kept_messages += kept.len();
                    if kept.len() == orig_len {
                        out.push(trimmed.to_string());
                    } else {
                        v["messages"] = serde_json::Value::Array(kept);
                        out.push(v.to_string());
                    }
                }
            }
            "checkpoint" => {
                if truncated {
                    continue;
                }
                let up_to = v
                    .get("upTo")
                    .and_then(|u| u.as_u64())
                    .map(|n| n as usize)
                    .unwrap_or(0);
                if up_to <= kept_messages {
                    out.push(trimmed.to_string());
                }
            }
            _ => {
                if !truncated {
                    out.push(trimmed.to_string());
                }
            }
        }
    }
    let body = if out.is_empty() {
        String::new()
    } else {
        out.join("\n") + "\n"
    };
    crate::security::write_atomic_secure(&path, body.as_bytes(), true)
}

fn encode_base64(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3f) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((triple >> 6) & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(triple & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

fn decode_base64(input: &str) -> Result<Vec<u8>, String> {
    fn val(b: u8) -> Result<u8, String> {
        match b {
            b'A'..=b'Z' => Ok(b - b'A'),
            b'a'..=b'z' => Ok(b - b'a' + 26),
            b'0'..=b'9' => Ok(b - b'0' + 52),
            b'+' => Ok(62),
            b'/' => Ok(63),
            _ => Err(format!("invalid base64 byte: {}", b as char)),
        }
    }
    let bytes: Vec<u8> = input.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    if !bytes.len().is_multiple_of(4) {
        return Err("invalid base64 length".into());
    }
    let mut out = Vec::with_capacity((bytes.len() / 4) * 3);
    for chunk in bytes.as_chunks::<4>().0 {
        let a = val(chunk[0])?;
        let b = val(chunk[1])?;
        let pad1 = chunk[2] == b'=';
        let pad2 = chunk[3] == b'=';
        if pad1 && !pad2 {
            return Err("invalid base64 padding".into());
        }
        let c = if pad1 { 0 } else { val(chunk[2])? };
        let d = if pad2 { 0 } else { val(chunk[3])? };
        out.push((a << 2) | (b >> 4));
        if !pad1 {
            out.push((b << 4) | (c >> 2));
        }
        if !pad2 {
            out.push((c << 6) | d);
        }
    }
    Ok(out)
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
    use std::ffi::OsString;

    struct HomeEnvGuard(Option<OsString>);

    impl HomeEnvGuard {
        fn set(home: &Path) -> Self {
            let previous = std::env::var_os("HOME");
            std::env::set_var("HOME", home);
            Self(previous)
        }
    }

    impl Drop for HomeEnvGuard {
        fn drop(&mut self) {
            if let Some(previous) = self.0.take() {
                std::env::set_var("HOME", previous);
            } else {
                std::env::remove_var("HOME");
            }
        }
    }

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
    fn append_agent_turn_with_tools_persists_tool_traces() {
        let ws = std::env::temp_dir().join(format!("champ-slog-tools-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&ws);
        std::fs::create_dir_all(&ws).unwrap();
        let trace = vec![
            serde_json::json!({"role": "assistant", "content": "", "tool_calls": [{"id": "c1", "function": {"name": "read_file"}}]}),
            serde_json::json!({"role": "tool", "tool_call_id": "c1", "content": "1: fn main() {}"}),
        ];
        append_agent_turn_with_tools(&ws, Some("s2"), "m", "inspect", "done", &trace).unwrap();
        let raw = std::fs::read_to_string(sessions_dir(&ws).join("s2.jsonl")).unwrap();
        assert!(raw.contains("\"tool_calls\""));
        assert!(raw.contains("read_file"));
        assert!(raw.contains("\"role\":\"tool\""));
        let _ = std::fs::remove_dir_all(&ws);
    }

    #[test]
    fn file_checkpoint_restores_modified_and_removes_created_files() {
        let ws = std::env::temp_dir().join(format!("champ-cp-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&ws);
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::write(ws.join("a.txt"), "before").unwrap();
        let cp = create_file_checkpoint(&ws, "s-cp", &["a.txt".into(), "new.txt".into()]).unwrap();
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

    #[test]
    fn binary_file_checkpoint_roundtrips_non_utf8_bytes() {
        let ws = std::env::temp_dir().join(format!("champ-cp-bin-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&ws);
        std::fs::create_dir_all(&ws).unwrap();
        let orig_bytes: Vec<u8> = vec![
            0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0xff, 0x00, 0xfe,
        ];
        std::fs::write(ws.join("img.bin"), &orig_bytes).unwrap();
        let cp = create_file_checkpoint(&ws, "s-bin", &["img.bin".into()]).unwrap();
        std::fs::write(ws.join("img.bin"), b"corrupted").unwrap();
        let restored = restore_file_checkpoint(&ws, "s-bin", Some(&cp)).unwrap();
        assert_eq!(restored, vec!["img.bin"]);
        assert_eq!(std::fs::read(ws.join("img.bin")).unwrap(), orig_bytes);
        let _ = std::fs::remove_dir_all(&ws);
    }

    #[test]
    fn checkpoint_sshfs_manifest_uses_remote_state_and_restores() {
        let _env_lock = crate::security::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let home = std::env::temp_dir().join(format!(
            "champ-checkpoint-sshfs-session-{}-{}",
            std::process::id(),
            crate::security::random_hex(4)
        ));
        let _ = std::fs::remove_dir_all(&home);
        let _home_guard = HomeEnvGuard::set(&home);
        let mount = home.join(".champ/mounts/remote-session");
        std::fs::create_dir_all(&mount).unwrap();
        std::fs::write(mount.join("a.txt"), "before").unwrap();

        let cp_id = create_file_checkpoint(&mount, "s-sshfs", &["a.txt".into()]).unwrap();
        let state_store =
            home.join(".champ/remote-state/remote-session/.champ/checkpoints/s-sshfs.json");
        assert!(
            state_store.is_file(),
            "checkpoint manifest must be in local state"
        );
        assert!(
            !mount.join(".champ/checkpoints/s-sshfs.json").exists(),
            "checkpoint manifest must not be written into the mounted workspace"
        );

        std::fs::write(mount.join("a.txt"), "after").unwrap();
        record_post_checkpoint_hashes(&mount, "s-sshfs", &cp_id).unwrap();
        restore_file_checkpoint(&mount, "s-sshfs", Some(&cp_id)).unwrap();
        assert_eq!(
            std::fs::read_to_string(mount.join("a.txt")).unwrap(),
            "before"
        );
        drop(_home_guard);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn checkpoint_local_workspace_keeps_store_path() {
        let ws = std::env::temp_dir().join(format!(
            "champ-checkpoint-local-{}-{}",
            std::process::id(),
            crate::security::random_hex(4)
        ));
        std::fs::create_dir_all(&ws).unwrap();

        let ws_root = ws.canonicalize().expect("workspace canonicalize");
        assert_eq!(
            checkpoints_file(&ws, "s-local").unwrap(),
            ws_root
                .join(".champ")
                .join("checkpoints")
                .join("s-local.json")
        );
        let _ = std::fs::remove_dir_all(&ws);
    }

    #[test]
    fn truncate_session_to_turn_count_uses_turn_boundaries_and_drops_stale_checkpoints() {
        let ws = std::env::temp_dir().join(format!("champ-trunc-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&ws);
        std::fs::create_dir_all(&ws).unwrap();
        append_agent_turn(&ws, Some("s-t"), "m", "u1", "a1").unwrap();
        append_checkpoint(&ws, "s-t", "cp1", "after turn 1").unwrap();
        append_agent_turn(&ws, Some("s-t"), "m", "u2", "a2").unwrap();
        append_checkpoint(&ws, "s-t", "cp2", "after turn 2").unwrap();
        append_agent_turn(&ws, Some("s-t"), "m", "u3", "a3").unwrap();

        truncate_session_to_turn_count(&ws, "s-t", 1).unwrap();
        let raw = std::fs::read_to_string(sessions_dir(&ws).join("s-t.jsonl")).unwrap();
        assert!(raw.contains("\"u1\""));
        assert!(raw.contains("\"cp1\""));
        assert!(!raw.contains("\"u2\""));
        assert!(!raw.contains("\"cp2\""));
        assert!(!raw.contains("\"u3\""));

        truncate_session_to_turn_count(&ws, "s-t", 0).unwrap();
        let raw_zero = std::fs::read_to_string(sessions_dir(&ws).join("s-t.jsonl")).unwrap();
        assert!(raw_zero.contains("\"kind\":\"header\""));
        assert!(!raw_zero.contains("\"u1\""));
        assert!(!raw_zero.contains("\"cp1\""));
        let _ = std::fs::remove_dir_all(&ws);
    }

    #[test]
    fn git_shadow_snapshot_reverts_shell_mutations_without_touching_real_git() {
        let ws = std::env::temp_dir().join(format!(
            "champ-shadow-git-{}-{}",
            std::process::id(),
            crate::security::random_hex(4)
        ));
        let _ = std::fs::remove_dir_all(&ws);
        std::fs::create_dir_all(&ws).unwrap();
        let init = std::process::Command::new("git")
            .args(["init", "--quiet"])
            .current_dir(&ws)
            .status()
            .unwrap();
        assert!(init.success());
        std::fs::write(ws.join("keep.txt"), "before\n").unwrap();
        std::fs::write(ws.join("delete_me.txt"), "exists\n").unwrap();

        let tree_sha = create_git_shadow_snapshot(&ws).expect("shadow tree sha");
        // Simulate arbitrary shell side effects: modify, delete, and create new file.
        std::fs::write(ws.join("keep.txt"), "mutated by shell\n").unwrap();
        std::fs::remove_file(ws.join("delete_me.txt")).unwrap();
        std::fs::write(ws.join("created_by_shell.txt"), "new file\n").unwrap();

        let restored = restore_git_shadow_snapshot(&ws, &tree_sha).unwrap();
        assert!(!restored.is_empty());
        assert_eq!(
            std::fs::read_to_string(ws.join("keep.txt")).unwrap(),
            "before\n"
        );
        assert_eq!(
            std::fs::read_to_string(ws.join("delete_me.txt")).unwrap(),
            "exists\n"
        );
        assert!(!ws.join("created_by_shell.txt").exists());
        // Verify real git index has no staged changes from shadow operations.
        let diff_cached = std::process::Command::new("git")
            .args(["diff", "--cached", "--name-only"])
            .current_dir(&ws)
            .output()
            .unwrap();
        assert!(diff_cached.stdout.is_empty());

        // Also verify SQLite live sync worked during append_agent_turn
        append_agent_turn(
            &ws,
            Some("live-sql-1"),
            "gpt-4o",
            "find needle alpha",
            "found it",
        )
        .unwrap();
        let store = crate::storage::open_workspace_store(&ws).unwrap();
        use crate::storage::SessionStore as _;
        let hits = store.search_sessions("needle", 5).unwrap();
        assert!(!hits.is_empty());
        let forked = store.fork_session("live-sql-1", "live-sql-fork").unwrap();
        assert_eq!(forked.id, "live-sql-fork");
        let replay = crate::session::load_session_replay(&ws, "live-sql-fork").unwrap();
        assert_eq!(replay.messages.len(), 2);

        let _ = std::fs::remove_dir_all(&ws);
    }
}
