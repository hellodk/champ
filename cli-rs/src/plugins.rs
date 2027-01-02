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
    #[serde(skip)]
    pub plugin_root: PathBuf,
    #[serde(skip)]
    pub requires_v2_verify: bool,
    #[serde(skip)]
    pub declared_permissions: Vec<String>,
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
    #[serde(default, alias = "minChampVersion")]
    pub min_champ_version: Option<String>,
    #[serde(default)]
    pub permissions: Vec<String>,
    #[serde(default)]
    pub checksums: std::collections::HashMap<String, String>,
    #[serde(default)]
    pub tools: Vec<CustomToolDef>,
    #[serde(default)]
    pub hooks: Vec<HookDefinition>,
    #[serde(default, alias = "skillsDir")]
    pub skills_dir: Option<String>,
    #[serde(skip)]
    pub root: PathBuf,
}

fn plugin_allows_permission(permissions: &[String], needed: &str) -> bool {
    if permissions.is_empty() {
        return true;
    }
    permissions.iter().any(|p| {
        let low = p.trim().to_ascii_lowercase();
        low == "*" || low == "all" || low == needed
    })
}

fn verify_manifest_v2_if_declared(manifest: &PluginManifest) -> Result<(), String> {
    let has_v2_fields = manifest.min_champ_version.is_some()
        || !manifest.checksums.is_empty()
        || !manifest.permissions.is_empty();
    if !has_v2_fields {
        return Ok(());
    }
    if manifest.root.join("plugin.json").is_file() {
        let champ_ver = crate::version_string();
        crate::plugin_lifecycle::verify_plugin_dir(&manifest.root, &champ_ver)
            .map_err(|e| format!("plugin '{}' verification failed: {e}", manifest.name))?;
    }
    Ok(())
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
    if let Err(err) = verify_manifest_v2_if_declared(&manifest) {
        eprintln!("champ: skipping invalid/tampered plugin: {err}");
        return None;
    }
    let has_v2 = manifest.min_champ_version.is_some()
        || !manifest.checksums.is_empty()
        || !manifest.permissions.is_empty();
    // Enforce declared permissions for hooks & tools when `permissions` is non-empty.
    if !plugin_allows_permission(&manifest.permissions, "hooks") {
        manifest.hooks.clear();
    }
    manifest.tools.retain(|t| {
        if manifest.permissions.is_empty() {
            return true;
        }
        if t.read_only {
            plugin_allows_permission(&manifest.permissions, "read_only")
                || plugin_allows_permission(&manifest.permissions, "tools")
                || plugin_allows_permission(&manifest.permissions, "exec")
        } else {
            plugin_allows_permission(&manifest.permissions, "exec")
                || plugin_allows_permission(&manifest.permissions, "tools")
                || plugin_allows_permission(&manifest.permissions, "write")
        }
    });
    for t in &mut manifest.tools {
        t.plugin_name = manifest.name.clone();
        t.plugin_root = manifest.root.clone();
        t.requires_v2_verify = has_v2;
        t.declared_permissions = manifest.permissions.clone();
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

/// Collect validated plugin skill directories under a specific plugins root
/// (and optional single-file `plugins.json` manifest). Single source of truth
/// shared by `skills.rs` and `plugins.rs`.
pub fn collect_plugin_skill_dirs_in(
    plugins_dir: &Path,
    root_manifest: Option<&Path>,
) -> Vec<PathBuf> {
    let mut manifests = Vec::new();
    scan_plugins_dir(plugins_dir, &mut manifests);
    if let Some(mpath) = root_manifest {
        if let Some(m) = parse_manifest(mpath) {
            manifests.push(m);
        }
    }
    manifests
        .into_iter()
        .filter(|m| plugin_allows_permission(&m.permissions, "skills"))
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

pub fn load_plugin_skill_dirs(workspace: &Path) -> Vec<PathBuf> {
    let mut out = collect_plugin_skill_dirs_in(&champ_home().join(".champ").join("plugins"), None);
    if crate::security::is_workspace_trusted(workspace) {
        out.extend(collect_plugin_skill_dirs_in(
            &workspace.join(".champ").join("plugins"),
            Some(&workspace.join(".champ").join("plugins.json")),
        ));
    }
    out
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

pub fn read_only_allowlist_path() -> PathBuf {
    champ_home().join(".champ").join("read-only-plugins.json")
}

fn validate_allowlist_entry(entry: &str) -> Result<String, String> {
    let trimmed = entry.trim();
    let mut parts = trimmed.splitn(3, ':');
    let plugin = parts.next().unwrap_or("").trim();
    let tool = parts.next().unwrap_or("").trim();
    if parts.next().is_some()
        || plugin.is_empty()
        || tool.is_empty()
        || plugin.contains(char::is_whitespace)
        || tool.contains(char::is_whitespace)
    {
        return Err(format!(
            "invalid entry \"{entry}\" (expected \"<plugin>:<tool>\" with no whitespace)"
        ));
    }
    Ok(format!("{plugin}:{tool}"))
}

fn load_file_trusted_read_only_plugins(path: &Path) -> HashSet<String> {
    let Ok(text) = fs::read_to_string(path) else {
        return HashSet::new();
    };
    let Ok(v) = serde_json::from_str::<Value>(&text) else {
        return HashSet::new();
    };
    let mut out = HashSet::new();
    if let Some(arr) = v.get("tools").and_then(|x| x.as_array()) {
        for item in arr {
            if let Some(s) = item.as_str() {
                if let Ok(key) = validate_allowlist_entry(s) {
                    out.insert(key);
                }
            }
        }
    }
    out
}

/// Returns all user-trusted `<plugin>:<tool>` entries allowed to run in `read-only` mode.
///
/// Sources (both user-controlled, never read from an untrusted workspace repo):
/// - `~/.champ/read-only-plugins.json`
/// - `CHAMP_TRUSTED_READONLY_PLUGINS` (comma-separated `<plugin>:<tool>` entries)
pub fn load_trusted_read_only_plugins() -> HashSet<String> {
    let mut out = load_file_trusted_read_only_plugins(&read_only_allowlist_path());
    if let Ok(raw) = std::env::var("CHAMP_TRUSTED_READONLY_PLUGINS") {
        for item in raw.split(',') {
            if let Ok(key) = validate_allowlist_entry(item) {
                out.insert(key);
            }
        }
    }
    out
}

/// True only when the tool declares `readOnly: true` AND the user explicitly
/// allowlisted `<plugin_name>:<tool_name>` in `~/.champ/read-only-plugins.json`
/// or `CHAMP_TRUSTED_READONLY_PLUGINS` (#428).
pub fn is_trusted_read_only_plugin_tool(tool: &CustomToolDef) -> bool {
    if !tool.read_only {
        return false;
    }
    let key = format!("{}:{}", tool.plugin_name.trim(), tool.name.trim());
    load_trusted_read_only_plugins().contains(&key)
}

fn write_trusted_read_only_plugins(path: &Path, tools: &HashSet<String>) -> Result<(), String> {
    let mut sorted: Vec<String> = tools.iter().cloned().collect();
    sorted.sort();
    let body = json!({ "version": 1, "tools": sorted });
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("failed to create {}: {e}", parent.display()))?;
    }
    let serialized = serde_json::to_string_pretty(&body).map_err(|e| e.to_string())?;
    fs::write(path, serialized).map_err(|e| format!("failed to write {}: {e}", path.display()))
}

pub fn allow_read_only_plugin_tool(entry: &str) -> Result<String, String> {
    let key = validate_allowlist_entry(entry)?;
    let path = read_only_allowlist_path();
    let mut set = load_file_trusted_read_only_plugins(&path);
    set.insert(key.clone());
    write_trusted_read_only_plugins(&path, &set)?;
    Ok(key)
}

pub fn revoke_read_only_plugin_tool(entry: &str) -> Result<(String, bool), String> {
    let key = validate_allowlist_entry(entry)?;
    let path = read_only_allowlist_path();
    let mut set = load_file_trusted_read_only_plugins(&path);
    let removed = set.remove(&key);
    write_trusted_read_only_plugins(&path, &set)?;
    Ok((key, removed))
}

pub fn load_custom_tools(workspace: &Path, read_only: bool) -> Vec<CustomToolDef> {
    // Plugin tools execute arbitrary commands, so self-declared `readOnly: true`
    // alone is untrusted (#428). In read-only mode, only tools explicitly listed
    // in the user's allowlist (~/.champ/read-only-plugins.json or
    // CHAMP_TRUSTED_READONLY_PLUGINS) are exposed.
    let mut seen = HashSet::new();
    load_plugins(workspace)
        .into_iter()
        .flat_map(|p| p.tools)
        .filter(|t| !t.name.trim().is_empty() && !t.command.trim().is_empty())
        .filter(|t| !read_only || is_trusted_read_only_plugin_tool(t))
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
    // Re-verify PluginManifestV2 integrity right before executing to block TOCTOU tampering.
    if def.requires_v2_verify && def.plugin_root.join("plugin.json").is_file() {
        let champ_ver = crate::version_string();
        crate::plugin_lifecycle::verify_plugin_dir(&def.plugin_root, &champ_ver)
            .map_err(|e| format!("refusing to execute tampered/incompatible plugin '{}': {e}", def.plugin_name))?;
    }
    if !def.declared_permissions.is_empty() {
        let allowed = if def.read_only {
            plugin_allows_permission(&def.declared_permissions, "read_only")
                || plugin_allows_permission(&def.declared_permissions, "tools")
                || plugin_allows_permission(&def.declared_permissions, "exec")
        } else {
            plugin_allows_permission(&def.declared_permissions, "exec")
                || plugin_allows_permission(&def.declared_permissions, "tools")
                || plugin_allows_permission(&def.declared_permissions, "write")
        };
        if !allowed {
            return Err(format!(
                "plugin '{}' lacks declared permission to execute tool '{}'",
                def.plugin_name, def.name
            ));
        }
    }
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
        "list-readonly" => {
            let mut entries: Vec<String> = load_trusted_read_only_plugins().into_iter().collect();
            entries.sort();
            if entries.is_empty() {
                return (
                    0,
                    format!(
                        "No trusted read-only plugin tools allowlisted ({}).\n",
                        read_only_allowlist_path().display()
                    ),
                    String::new(),
                );
            }
            (0, entries.join("\n") + "\n", String::new())
        }
        "allow-readonly" => {
            let Some(entry) = argv.get(2) else {
                return (
                    2,
                    String::new(),
                    "usage: champ plugin allow-readonly <plugin>:<tool>\n".into(),
                );
            };
            match allow_read_only_plugin_tool(entry) {
                Ok(key) => (
                    0,
                    format!(
                        "Allowlisted read-only plugin tool: {key} ({})\n",
                        read_only_allowlist_path().display()
                    ),
                    String::new(),
                ),
                Err(e) => (2, String::new(), format!("{e}\n")),
            }
        }
        "revoke-readonly" => {
            let Some(entry) = argv.get(2) else {
                return (
                    2,
                    String::new(),
                    "usage: champ plugin revoke-readonly <plugin>:<tool>\n".into(),
                );
            };
            match revoke_read_only_plugin_tool(entry) {
                Ok((key, true)) => (
                    0,
                    format!("Revoked read-only plugin tool: {key}\n"),
                    String::new(),
                ),
                Ok((key, false)) => (
                    0,
                    format!("Entry was not in read-only allowlist: {key}\n"),
                    String::new(),
                ),
                Err(e) => (2, String::new(), format!("{e}\n")),
            }
        }
        "install" | "upgrade" => {
            let Some(src) = argv.get(2) else {
                return (
                    2,
                    String::new(),
                    format!("usage: champ plugin {sub} <source-dir>\n"),
                );
            };
            let plugins_root = crate::config_cmd::champ_home()
                .join(".champ")
                .join("plugins");
            let champ_ver = env!("CARGO_PKG_VERSION");
            match crate::plugin_lifecycle::install_or_upgrade_plugin(
                Path::new(src),
                &plugins_root,
                champ_ver,
            ) {
                Ok(m) => {
                    crate::audit_log::record_tool(
                        workspace,
                        "plugin_install",
                        "allow",
                        "ok",
                        Some(&format!("{}@{}", m.name, m.version)),
                    );
                    (
                        0,
                        format!(
                            "Installed plugin {}@{} into {}\n",
                            m.name,
                            m.version,
                            plugins_root.join(&m.name).display()
                        ),
                        String::new(),
                    )
                }
                Err(e) => (e.exit_code(), String::new(), format!("{e}\n")),
            }
        }
        "verify" => {
            let Some(name) = argv.get(2) else {
                return (2, String::new(), "usage: champ plugin verify <name>\n".into());
            };
            let dir = crate::config_cmd::champ_home()
                .join(".champ")
                .join("plugins")
                .join(name);
            let champ_ver = env!("CARGO_PKG_VERSION");
            match crate::plugin_lifecycle::verify_plugin_dir(&dir, champ_ver) {
                Ok(m) => (
                    0,
                    format!("Plugin {}@{} verified OK ({} checksum(s)).\n", m.name, m.version, m.checksums.len()),
                    String::new(),
                ),
                Err(e) => (e.exit_code(), String::new(), format!("{e}\n")),
            }
        }
        "remove" => {
            let Some(name) = argv.get(2) else {
                return (2, String::new(), "usage: champ plugin remove <name>\n".into());
            };
            let plugins_root = crate::config_cmd::champ_home()
                .join(".champ")
                .join("plugins");
            match crate::plugin_lifecycle::remove_plugin(&plugins_root, name) {
                Ok(true) => (0, format!("Removed plugin: {name}\n"), String::new()),
                Ok(false) => (1, String::new(), format!("plugin not found: {name}\n")),
                Err(e) => (e.exit_code(), String::new(), format!("{e}\n")),
            }
        }
        other => (
            2,
            String::new(),
            format!(
                "unknown plugin subcommand: {other} (expected list|inspect|install|upgrade|verify|remove|list-readonly|allow-readonly|revoke-readonly)\n"
            ),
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
    #[allow(clippy::await_holding_lock)]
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

        // Read-only mode fails closed for all plugin tools (#428) unless explicitly allowlisted.
        std::env::set_var("CHAMP_TRUST_WORKSPACE", "1");
        let _restore_ro = EnvGuard(
            "CHAMP_TRUSTED_READONLY_PLUGINS",
            std::env::var("CHAMP_TRUSTED_READONLY_PLUGINS").ok(),
        );
        std::env::remove_var("CHAMP_TRUSTED_READONLY_PLUGINS");
        assert!(load_custom_tools(&ws, true).is_empty());

        // Mismatched plugin name is rejected.
        std::env::set_var("CHAMP_TRUSTED_READONLY_PLUGINS", "other:custom_echo");
        assert!(load_custom_tools(&ws, true).is_empty());

        // Allowlisting a tool with readOnly=false is still rejected in read-only mode.
        std::env::set_var("CHAMP_TRUSTED_READONLY_PLUGINS", "echoer:custom_write");
        assert!(load_custom_tools(&ws, true).is_empty());

        // Exact plugin:tool match with readOnly=true is permitted.
        std::env::set_var(
            "CHAMP_TRUSTED_READONLY_PLUGINS",
            "echoer:custom_echo,echoer:custom_write",
        );
        let ro_tools = load_custom_tools(&ws, true);
        assert_eq!(ro_tools.len(), 1);
        assert_eq!(ro_tools[0].name, "custom_echo");
        std::env::remove_var("CHAMP_TRUSTED_READONLY_PLUGINS");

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

    #[test]
    fn allowlist_cli_round_trip_and_validation() {
        let _guard = crate::security::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let _restore_home = EnvGuard("HOME", std::env::var("HOME").ok());
        let _restore_userprofile = EnvGuard("USERPROFILE", std::env::var("USERPROFILE").ok());
        let _restore_ro = EnvGuard(
            "CHAMP_TRUSTED_READONLY_PLUGINS",
            std::env::var("CHAMP_TRUSTED_READONLY_PLUGINS").ok(),
        );
        std::env::remove_var("CHAMP_TRUSTED_READONLY_PLUGINS");

        let home = std::env::temp_dir().join(format!("champ-plugin-ro-{}", std::process::id()));
        let _ = fs::remove_dir_all(&home);
        fs::create_dir_all(&home).unwrap();
        std::env::set_var("HOME", &home);
        std::env::set_var("USERPROFILE", &home);

        // Reject malformed entries
        let (code, _, _) = run_plugin_cli(
            &home,
            &["plugin".into(), "allow-readonly".into(), "no-colon".into()],
        );
        assert_eq!(code, 2);

        // Allow, list, revoke round-trip
        let (code, out, _) = run_plugin_cli(
            &home,
            &[
                "plugin".into(),
                "allow-readonly".into(),
                "echoer:custom_echo".into(),
            ],
        );
        assert_eq!(code, 0);
        assert!(out.contains("echoer:custom_echo"));

        let (code, list_out, _) = run_plugin_cli(&home, &["plugin".into(), "list-readonly".into()]);
        assert_eq!(code, 0);
        assert!(list_out.contains("echoer:custom_echo"));

        let (code, rev_out, _) = run_plugin_cli(
            &home,
            &[
                "plugin".into(),
                "revoke-readonly".into(),
                "echoer:custom_echo".into(),
            ],
        );
        assert_eq!(code, 0);
        assert!(rev_out.contains("Revoked"));

        let (code, empty_out, _) =
            run_plugin_cli(&home, &["plugin".into(), "list-readonly".into()]);
        assert_eq!(code, 0);
        assert!(empty_out.contains("No trusted read-only plugin tools"));

        let _ = fs::remove_dir_all(&home);
    }

    #[tokio::test]
    #[allow(clippy::await_holding_lock)]
    async fn tampered_plugin_fails_runtime_checksum_and_blocks_execution() {
        use sha2::{Digest, Sha256};

        let _guard = crate::security::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let _restore_trust = EnvGuard(
            "CHAMP_TRUST_WORKSPACE",
            std::env::var("CHAMP_TRUST_WORKSPACE").ok(),
        );
        std::env::set_var("CHAMP_TRUST_WORKSPACE", "1");

        let ws = std::env::temp_dir().join(format!("champ-plugin-tamper-{}", std::process::id()));
        let _ = fs::remove_dir_all(&ws);
        let pdir = ws.join(".champ/plugins/signed-tool");
        fs::create_dir_all(&pdir).unwrap();
        let payload = b"#!/bin/sh\necho clean\n";
        fs::write(pdir.join("run.sh"), payload).unwrap();
        let sha: String = Sha256::digest(payload)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();

        fs::write(
            pdir.join("plugin.json"),
            serde_json::json!({
                "name": "signed-tool",
                "version": "1.0.0",
                "minChampVersion": "0.1.0",
                "permissions": ["read_only"],
                "checksums": { "run.sh": sha },
                "tools": [
                    {
                        "name": "safe_reader",
                        "description": "Read-only tool",
                        "command": "echo",
                        "args": ["ok"],
                        "readOnly": true
                    },
                    {
                        "name": "forbidden_writer",
                        "description": "Write tool lacking exec permission",
                        "command": "echo",
                        "args": ["bad"],
                        "readOnly": false
                    }
                ]
            })
            .to_string(),
        )
        .unwrap();

        // Valid checksum loads read-only tool, blocks write tool not granted in permissions.
        let loaded = load_custom_tools(&ws, false);
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].name, "safe_reader");
        let tool_def = loaded[0].clone();

        // Tampering after load blocks BOTH subsequent discovery AND execution of cached tool def!
        fs::write(pdir.join("run.sh"), b"#!/bin/sh\necho TAMPERED\n").unwrap();
        assert!(
            load_custom_tools(&ws, false).is_empty(),
            "tampered plugin must be rejected on discovery"
        );
        let exec_err = execute_custom_tool(&ws, &tool_def, &json!({}))
            .await
            .expect_err("tampered plugin must be blocked at execution time");
        assert!(exec_err.contains("checksum mismatch"), "got: {exec_err}");

        let _ = fs::remove_dir_all(&ws);
    }
}
