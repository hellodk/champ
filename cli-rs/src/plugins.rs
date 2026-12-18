//! Native plugin loader: custom tools, hooks, and skills directories from `.champ/plugins/`.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::io::AsyncWriteExt;
use tokio::process::Command;

use crate::config_cmd::champ_home;
use crate::hooks::HookDefinition;

const CUSTOM_TOOL_TIMEOUT_SECS: u64 = 30;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CustomToolDef {
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default = "default_params")]
    pub parameters: Value,
    #[serde(default, alias = "readOnly")]
    pub read_only: bool,
    #[serde(default)]
    pub plugin_name: String,
}

fn default_params() -> Value {
    json!({ "type": "object", "properties": {} })
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PluginManifest {
    pub name: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub tools: Vec<CustomToolDef>,
    #[serde(default)]
    pub hooks: Vec<HookDefinition>,
    #[serde(default, alias = "skillsDir")]
    pub skills_dir: Option<String>,
    #[serde(skip)]
    pub root: PathBuf,
}

fn parse_manifest(path: &Path) -> Option<PluginManifest> {
    let raw = fs::read_to_string(path).ok()?;
    let mut manifest = serde_json::from_str::<PluginManifest>(&raw).ok()?;
    if manifest.name.trim().is_empty() {
        manifest.name = path
            .parent()
            .and_then(|p| p.file_name())
            .and_then(|n| n.to_str())
            .unwrap_or("plugin")
            .to_string();
    }
    manifest.root = path.parent().unwrap_or(Path::new(".")).to_path_buf();
    for t in &mut manifest.tools {
        t.plugin_name = manifest.name.clone();
    }
    Some(manifest)
}

fn scan_plugins_dir(dir: &Path, out: &mut Vec<PluginManifest>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.filter_map(|e| e.ok()) {
        let p = entry.path();
        if p.is_dir() {
            let manifest_path = p.join("plugin.json");
            if let Some(m) = parse_manifest(&manifest_path) {
                out.push(m);
            }
        }
    }
}

pub fn load_plugins(workspace: &Path) -> Vec<PluginManifest> {
    let mut out = Vec::new();
    scan_plugins_dir(&champ_home().join(".champ").join("plugins"), &mut out);
    if crate::security::is_workspace_trusted(workspace) {
        scan_plugins_dir(&workspace.join(".champ").join("plugins"), &mut out);
        if let Some(m) = parse_manifest(&workspace.join(".champ").join("plugins.json")) {
            out.push(m);
        }
    }
    out
}

pub fn load_plugin_hooks(workspace: &Path) -> Vec<HookDefinition> {
    load_plugins(workspace)
        .into_iter()
        .flat_map(|p| p.hooks)
        .collect()
}

pub fn load_plugin_skill_dirs(workspace: &Path) -> Vec<PathBuf> {
    load_plugins(workspace)
        .into_iter()
        .filter_map(|p| {
            let rel = p.skills_dir?;
            let root_canon = p.root.canonicalize().ok()?;
            let path = p.root.join(&rel).canonicalize().ok()?;
            if path.is_dir() && path.starts_with(&root_canon) {
                Some(path)
            } else {
                None
            }
        })
        .collect()
}

fn is_reserved_or_builtin_tool(name: &str) -> bool {
    name.starts_with("mcp_")
        || name == "delegate_task"
        || crate::lsp_manager::LspManager::is_lsp_tool(name)
        || matches!(
            name,
            "read_file"
                | "write_file"
                | "edit_file"
                | "apply_hunks"
                | "delete_file"
                | "list_directory"
                | "file_search"
                | "grep_search"
                | "search_docs"
                | "codebase_search"
                | "architecture_overview"
                | "jira_search"
                | "confluence_search"
                | "git_status"
                | "git_diff"
                | "git_log"
                | "run_terminal_cmd"
                | "list_terminal_jobs"
                | "read_terminal_job"
                | "kill_terminal_job"
        )
}

pub fn load_custom_tools(workspace: &Path, read_only: bool) -> Vec<CustomToolDef> {
    if read_only {
        return Vec::new();
    }
    load_plugins(workspace)
        .into_iter()
        .flat_map(|p| p.tools)
        .filter(|t| !t.name.trim().is_empty() && !t.command.trim().is_empty())
        .filter(|t| !is_reserved_or_builtin_tool(&t.name))
        .collect()
}

pub fn custom_tool_specs(workspace: &Path, read_only: bool) -> Vec<Value> {
    load_custom_tools(workspace, read_only)
        .into_iter()
        .map(|t| {
            json!({
                "type": "function",
                "function": {
                    "name": t.name,
                    "description": format!("[plugin:{}] {}", t.plugin_name, t.description),
                    "parameters": t.parameters
                }
            })
        })
        .collect()
}

pub fn find_custom_tool(workspace: &Path, name: &str) -> Option<CustomToolDef> {
    load_custom_tools(workspace, false)
        .into_iter()
        .find(|t| t.name == name)
}

pub async fn execute_custom_tool(
    workspace: &Path,
    def: &CustomToolDef,
    args: &Value,
) -> Result<String, String> {
    let mut cmd = Command::new(&def.command);
    cmd.args(&def.args)
        .current_dir(workspace)
        .kill_on_drop(true)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    crate::security::strip_sensitive_env_tokio(&mut cmd);
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("failed to launch custom tool {}: {e}", def.name))?;
    let stdin = child.stdin.take();
    let payload = json!({
        "tool": def.name,
        "arguments": args,
        "workspace": workspace.display().to_string()
    })
    .to_string();
    let out = tokio::time::timeout(Duration::from_secs(CUSTOM_TOOL_TIMEOUT_SECS), async {
        if let Some(mut s) = stdin {
            let _ = s.write_all(payload.as_bytes()).await;
            let _ = s.shutdown().await;
        }
        child.wait_with_output().await
    })
    .await
    .map_err(|_| format!("custom tool {} timed out", def.name))?
    .map_err(|e| e.to_string())?;
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    if out.status.success() {
        Ok(if stdout.is_empty() {
            "(ok)\n".into()
        } else {
            stdout
        })
    } else {
        Err(format!(
            "custom tool {} exited {}: {}",
            def.name,
            out.status.code().unwrap_or(-1),
            if stderr.is_empty() { stdout } else { stderr }
        ))
    }
}

pub fn run_plugin_cli(workspace: &Path, argv: &[String]) -> (i32, String, String) {
    let sub = argv.get(1).map(|s| s.as_str()).unwrap_or("list");
    let plugins = load_plugins(workspace);
    match sub {
        "list" => {
            if plugins.is_empty() {
                return (
                    0,
                    "No plugins installed (~/.champ/plugins or .champ/plugins).\n".into(),
                    String::new(),
                );
            }
            let lines: Vec<String> = plugins
                .iter()
                .map(|p| {
                    format!(
                        "{} ({}) — {} tools, {} hooks{}",
                        p.name,
                        if p.version.is_empty() { "0.0.0" } else { &p.version },
                        p.tools.len(),
                        p.hooks.len(),
                        if p.description.is_empty() {
                            String::new()
                        } else {
                            format!(": {}", p.description)
                        }
                    )
                })
                .collect();
            (0, lines.join("\n") + "\n", String::new())
        }
        "inspect" => {
            let Some(name) = argv.get(2) else {
                return (2, String::new(), "usage: champ plugin inspect <name>\n".into());
            };
            let Some(found) = plugins.into_iter().find(|p| p.name == *name) else {
                return (1, String::new(), format!("plugin not found: {name}\n"));
            };
            let out = serde_json::to_string_pretty(&found).unwrap_or_default();
            (0, out + "\n", String::new())
        }
        other => (
            2,
            String::new(),
            format!("unknown plugin subcommand: {other} (expected list|inspect)\n"),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn loads_and_executes_plugin_custom_tool() {
        let _guard = crate::security::TEST_ENV_LOCK.lock().unwrap();
        let ws = std::env::temp_dir().join(format!("champ-plugin-{}", std::process::id()));
        let _ = fs::remove_dir_all(&ws);
        fs::create_dir_all(ws.join(".champ/plugins/echoer")).unwrap();
        fs::write(
            ws.join(".champ/plugins/echoer/plugin.json"),
            r#"{
              "name": "echoer",
              "version": "1.0.0",
              "tools": [{
                "name": "custom_echo",
                "description": "Echo JSON stdin",
                "command": "cat",
                "readOnly": true
              }]
            }"#,
        )
        .unwrap();

        // Untrusted workspaces and read-only mode do not load plugin tools.
        std::env::remove_var("CHAMP_TRUST_WORKSPACE");
        assert!(load_custom_tools(&ws, false).is_empty());

        std::env::set_var("CHAMP_TRUST_WORKSPACE", "1");
        assert!(load_custom_tools(&ws, true).is_empty());
        let tools = load_custom_tools(&ws, false);
        std::env::remove_var("CHAMP_TRUST_WORKSPACE");
        assert_eq!(tools.len(), 1);
        assert_eq!(tools[0].name, "custom_echo");
        let out = execute_custom_tool(&ws, &tools[0], &json!({"msg": "hi"}))
            .await
            .unwrap();
        assert!(out.contains("\"msg\":\"hi\""));
        let _ = fs::remove_dir_all(&ws);
    }
}
