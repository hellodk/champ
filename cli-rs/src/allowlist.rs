//! Durable tool allow rules (`.champ/allowlist.json`).

use std::collections::HashSet;
use std::fs;
use std::path::Path;

use serde_json::{json, Value};

pub fn allowlist_path(workspace: &Path) -> std::path::PathBuf {
    workspace.join(".champ").join("allowlist.json")
}

/// Load persisted workspace tool allowlist only when the workspace is trusted.
pub fn load_tools(workspace: &Path) -> HashSet<String> {
    if !crate::security::is_workspace_trusted(workspace) {
        return HashSet::new();
    }
    load_tools_unchecked(workspace)
}

pub fn load_tools_unchecked(workspace: &Path) -> HashSet<String> {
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
    let mut tools: Vec<String> = load_tools_unchecked(workspace).into_iter().collect();
    if !tools.iter().any(|t| t == tool) {
        tools.push(tool.to_string());
        tools.sort();
    }
    let body = json!({ "version": 1, "tools": tools });
    crate::security::write_atomic_secure_bytes_under(
        workspace,
        &allowlist_path(workspace),
        body.to_string().as_bytes(),
        true,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn persists_tool_allow_and_respects_workspace_trust() {
        let _guard = crate::security::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let ws = std::env::temp_dir().join(format!("champ-allow-{}", std::process::id()));
        let _ = fs::remove_dir_all(&ws);
        fs::create_dir_all(&ws).unwrap();
        std::env::remove_var("CHAMP_TRUST_WORKSPACE");

        add_tool(&ws, "read_file").unwrap();
        add_tool(&ws, "read_file").unwrap();
        // Untrusted workspace must ignore workspace allowlist.json.
        assert!(load_tools(&ws).is_empty());

        std::env::set_var("CHAMP_TRUST_WORKSPACE", "1");
        let loaded = load_tools(&ws);
        std::env::remove_var("CHAMP_TRUST_WORKSPACE");
        assert_eq!(loaded.len(), 1);
        assert!(loaded.contains("read_file"));
        let _ = fs::remove_dir_all(&ws);
    }
}
