//! Native plugin loader: custom tools, hooks, and skills directories from `.champ/plugins/`.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;

use crate::config_cmd::champ_home;
use crate::hooks::HookDefinition;

const CUSTOM_TOOL_TIMEOUT_SECS: u64 = 30;
const MAX_PLUGIN_OUTPUT_BYTES: usize = 1024 * 1024;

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
    let mut dirs: Vec<PathBuf> = entries
        .filter_map(|e| e.ok().map(|x| x.path()))
        .filter(|p| p.is_dir())
        .collect();
    dirs.sort();
    for p in dirs {
        let manifest_path = p.join("plugin.json");
        if let Some(m) = parse_manifest(&manifest_path) {
            out.push(m);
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
        || crate::agent::tools::is_builtin_tool(name)
        || matches!(
            name,
            "todo_write"
                | "ask_user"
                | "fetch_rules"
                | "read_file"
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
    // Plugin tools execute arbitrary commands, so self-declared `readOnly: true`
    // is untrusted; fail closed whenever the agent is read-only (#428).
    if read_only {
        return Vec::new();
    }
    let mut seen = HashSet::new();
    load_plugins(workspace)
        .into_iter()
        .flat_map(|p| p.tools)
        .filter(|t| !t.name.trim().is_empty() && !t.command.trim().is_empty())
        .filter(|t| !is_reserved_or_builtin_tool(&t.name))
        .filter(|t| seen.insert(t.name.clone()))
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

async fn read_capped<R: AsyncRead + Unpin>(reader_opt: Option<R>, cap: usize) -> (Vec<u8>, bool) {
    let Some(mut reader) = reader_opt else {
        return (Vec::new(), false);
    };
    let mut out = Vec::new();
    let mut buf = [0u8; 8192];
    let mut truncated = false;
    let mut total_read = 0usize;
    let drain_limit = cap.saturating_mul(8);
    loop {
        match reader.read(&mut buf).await {
            Ok(0) => break,
            Ok(n) => {
                total_read = total_read.saturating_add(n);
                if out.len() < cap {
                    let take = (cap - out.len()).min(n);
                    out.extend_from_slice(&buf[..take]);
                    if take < n {
                        truncated = true;
                    }
                } else {
                    truncated = true;
                }
                if total_read >= drain_limit {
                    break;
                }
            }
            Err(_) => break,
        }
    }
    (out, truncated)
}

fn format_capped_output(bytes: &[u8], truncated: bool) -> String {
    let mut s = String::from_utf8_lossy(bytes).into_owned();
    if truncated {
        if !s.ends_with('\n') && !s.is_empty() {
            s.push('\n');
        }
        s.push_str("… (output truncated at 1 MiB)\n");
    }
    s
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
    crate::security::apply_safe_subprocess_env_tokio(&mut cmd);
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("failed to launch custom tool {}: {e}", def.name))?;
    let stdin = child.stdin.take();
    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();
    let payload = json!({
        "tool": def.name,
        "arguments": args,
        "workspace": workspace.display().to_string()
    })
    .to_string();
    let ((stdout_bytes, stdout_trunc), (stderr_bytes, stderr_trunc), status_res) =
        tokio::time::timeout(Duration::from_secs(CUSTOM_TOOL_TIMEOUT_SECS), async {
            let write_fut = async {
                if let Some(mut s) = stdin {
                    let _ = s.write_all(payload.as_bytes()).await;
                    let _ = s.shutdown().await;
                }
            };
            let out_fut = read_capped(stdout_pipe, MAX_PLUGIN_OUTPUT_BYTES);
            let err_fut = read_capped(stderr_pipe, MAX_PLUGIN_OUTPUT_BYTES);
            let (_, out_res, err_res) = tokio::join!(write_fut, out_fut, err_fut);
            let status = child.wait().await;
            (out_res, err_res, status)
        })
        .await
        .map_err(|_| format!("custom tool {} timed out", def.name))?;
    let status = status_res.map_err(|e| e.to_string())?;
    let stdout = format_capped_output(&stdout_bytes, stdout_trunc);
    let stderr = format_capped_output(&stderr_bytes, stderr_trunc);
    if status.success() {
        Ok(if stdout.is_empty() {
            "(ok)\n".into()
        } else {
            stdout
        })
    } else {
        Err(format!(
            "custom tool {} exited {}: {}",
            def.name,
            status.code().unwrap_or(-1),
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

    struct EnvGuard(&'static str, Option<String>);
    impl Drop for EnvGuard {
        fn drop(&mut self) {
            if let Some(ref val) = self.1 {
                std::env::set_var(self.0, val);
            } else {
                std::env::remove_var(self.0);
            }
        }
    }

    #[tokio::test]
    async fn loads_and_executes_plugin_custom_tool() {
        let _guard = crate::security::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let _restore_trust = EnvGuard(
            "CHAMP_TRUST_WORKSPACE",
            std::env::var("CHAMP_TRUST_WORKSPACE").ok(),
        );
        let _restore_path = EnvGuard("PATH", std::env::var("PATH").ok());
        let ws = std::env::temp_dir().join(format!("champ-plugin-{}", std::process::id()));
        let _ = fs::remove_dir_all(&ws);
        fs::create_dir_all(ws.join(".champ/plugins/echoer")).unwrap();
        #[cfg(unix)]
        let tool_spec = r#"{
                "name": "custom_echo",
                "description": "Echo JSON stdin",
                "command": "cat",
                "readOnly": true
              }"#;
        #[cfg(windows)]
        let tool_spec = r#"{
                "name": "custom_echo",
                "description": "Echo JSON stdin",
                "command": "powershell",
                "args": ["-NoProfile", "-Command", "[Console]::In.ReadToEnd()"],
                "readOnly": true
              }"#;
        let write_tool_spec = r#"{
                "name": "custom_write",
                "description": "Write test",
                "command": "echo",
                "args": [],
                "parameters": { "type": "object", "properties": {} },
                "readOnly": false
              }"#;
        fs::write(
            ws.join(".champ/plugins/echoer/plugin.json"),
            format!(
                r#"{{
              "name": "echoer",
              "version": "1.0.0",
              "tools": [{tool_spec}, {write_tool_spec}]
            }}"#
            ),
        )
        .unwrap();

        // Untrusted workspaces do not load plugin tools.
        std::env::remove_var("CHAMP_TRUST_WORKSPACE");
        assert!(load_custom_tools(&ws, false).is_empty());

        // Read-only mode fails closed for all plugin tools (#428), even self-declared readOnly.
        std::env::set_var("CHAMP_TRUST_WORKSPACE", "1");
        assert!(load_custom_tools(&ws, true).is_empty());

        let tools = load_custom_tools(&ws, false);
        std::env::remove_var("CHAMP_TRUST_WORKSPACE");
        assert_eq!(tools.len(), 2);
        assert_eq!(tools[0].name, "custom_echo");
        let out = execute_custom_tool(&ws, &tools[0], &json!({"msg": "hi"}))
            .await
            .unwrap();
        assert!(out.contains("\"msg\":\"hi\""));
        let _ = fs::remove_dir_all(&ws);
    }
}
