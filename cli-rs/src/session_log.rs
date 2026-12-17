use std::fs::OpenOptions;
use std::io::Write;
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
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .map_err(|e| e.to_string())?;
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
        writeln!(file, "{header}").map_err(|e| e.to_string())?;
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
    writeln!(file, "{record}").map_err(|e| e.to_string())?;
    Ok(())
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