//! Durable tool allow rules (`.champ/allowlist.json`).

use std::collections::HashSet;
use std::fs;
use std::path::Path;

use serde_json::{json, Value};

pub fn allowlist_path(workspace: &Path) -> std::path::PathBuf {
    workspace.join(".champ").join("allowlist.json")
}

pub fn load_tools(workspace: &Path) -> HashSet<String> {
    let path = allowlist_path(workspace);
    let Ok(text) = fs::read_to_string(&path) else {
        return HashSet::new();
    };
    let Ok(v) = serde_json::from_str::<Value>(&text) else {
        return HashSet::new();
    };
    let mut out = HashSet::new();
    if let Some(arr) = v.get("tools").and_then(|x| x.as_array()) {
        for item in arr {
            if let Some(s) = item.as_str() {
                out.insert(s.to_string());
            }
        }
    }
    out
}

pub fn add_tool(workspace: &Path, tool: &str) -> Result<(), String> {
    if tool.is_empty() {
        return Err("empty tool name".into());
    }
    let mut tools: Vec<String> = load_tools(workspace).into_iter().collect();
    if !tools.iter().any(|t| t == tool) {
        tools.push(tool.to_string());
        tools.sort();
    }
    let dir = workspace.join(".champ");
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let body = json!({ "version": 1, "tools": tools });
    fs::write(allowlist_path(workspace), body.to_string())
        .map_err(|e| e.to_string())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn persists_tool_allow() {
        let ws = std::env::temp_dir().join(format!("champ-allow-{}", std::process::id()));
        let _ = fs::remove_dir_all(&ws);
        fs::create_dir_all(&ws).unwrap();
        add_tool(&ws, "read_file").unwrap();
        add_tool(&ws, "read_file").unwrap();
        let loaded = load_tools(&ws);
        assert_eq!(loaded.len(), 1);
        assert!(loaded.contains("read_file"));
        let _ = fs::remove_dir_all(&ws);
    }
}