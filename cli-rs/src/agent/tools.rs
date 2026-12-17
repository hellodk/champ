use std::fs;
use std::path::{Component, Path, PathBuf};

use regex::Regex;
use serde_json::{json, Value};
use walkdir::WalkDir;

use super::integrations::{confluence_search, jira_search};
use super::sandbox::check_command;
use crate::agent::sandbox::SandboxCheck;

const MAX_READ: usize = 64 * 1024;
const MAX_GREP_MATCHES: usize = 80;
const MAX_GIT_DIFF: usize = 32 * 1024;

pub fn tool_specs(read_only: bool, mcp: Option<&crate::mcp_client::McpHub>) -> Vec<Value> {
    let mut tools = vec![
        tool("read_file", "Read a UTF-8 text file under the workspace", json!({
            "type": "object",
            "properties": { "path": { "type": "string" } },
            "required": ["path"]
        })),
        tool("list_directory", "List entries in a directory", json!({
            "type": "object",
            "properties": { "path": { "type": "string" } },
            "required": ["path"]
        })),
        tool("grep_search", "Regex search in workspace text files", json!({
            "type": "object",
            "properties": {
                "pattern": { "type": "string" },
                "path": { "type": "string" }
            },
            "required": ["pattern"]
        })),
        tool("search_docs", "Search markdown/docs for architecture and design keywords", json!({
            "type": "object",
            "properties": { "query": { "type": "string" } },
            "required": ["query"]
        })),
        tool(
            "codebase_search",
            "Hybrid semantic (persisted index) + keyword search over the workspace",
            json!({
                "type": "object",
                "properties": {
                    "query": { "type": "string" },
                    "topK": { "type": "integer" }
                },
                "required": ["query"]
            }),
        ),
        tool("architecture_overview", "Load docs/ARCHITECTURE.md summary from the workspace", json!({
            "type": "object",
            "properties": {},
        })),
        tool("jira_search", "Search Jira with JQL (requires JIRA_* env vars)", json!({
            "type": "object",
            "properties": {
                "jql": { "type": "string" },
                "max_results": { "type": "integer" }
            },
            "required": ["jql"]
        })),
        tool("confluence_search", "Search Confluence with CQL (requires CONFLUENCE_* env)", json!({
            "type": "object",
            "properties": {
                "cql": { "type": "string" },
                "limit": { "type": "integer" }
            },
            "required": ["cql"]
        })),
    ];
    if !read_only {
        tools.push(tool(
            "write_file",
            "Create or overwrite a text file in the workspace",
            json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string" },
                    "content": { "type": "string" }
                },
                "required": ["path", "content"]
            }),
        ));
        tools.push(tool(
            "edit_file",
            "Replace the first occurrence of old_string with new_string in a file",
            json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string" },
                    "old_string": { "type": "string" },
                    "new_string": { "type": "string" }
                },
                "required": ["path", "old_string", "new_string"]
            }),
        ));
        tools.push(tool(
            "run_terminal_cmd",
            "Run a shell command in the workspace (supervised; dangerous patterns blocked)",
            json!({
                "type": "object",
                "properties": { "command": { "type": "string" } },
                "required": ["command"]
            }),
        ));
    }
    tools.push(tool(
        "git_status",
        "Show git status --short in the workspace",
        json!({
            "type": "object",
            "properties": {},
        }),
    ));
    tools.push(tool(
        "git_diff",
        "Show git diff --stat and path diff in the workspace (read-only)",
        json!({
            "type": "object",
            "properties": {
                "path": { "type": "string" }
            },
        }),
    ));
    tools.push(tool(
        "git_log",
        "Show recent git commits oneline in the workspace (read-only)",
        json!({
            "type": "object",
            "properties": {
                "n": { "type": "integer" }
            },
        }),
    ));
    if let Some(hub) = mcp {
        tools.extend(hub.tool_specs());
    }
    tools
}

fn tool(name: &str, description: &str, parameters: Value) -> Value {
    json!({
        "type": "function",
        "function": {
            "name": name,
            "description": description,
            "parameters": parameters
        }
    })
}

pub fn resolve_in_workspace(workspace: &Path, rel: &str) -> Result<PathBuf, String> {
    if !rel.is_empty() && rel != "." && !Path::new(rel).is_absolute() && !is_safe_rel(rel) {
        return Err("path escapes workspace".into());
    }
    let path = PathBuf::from(rel);
    let joined = if path.is_absolute() {
        path
    } else {
        workspace.join(path)
    };
    let canon = joined
        .canonicalize()
        .map_err(|e| format!("path error: {e}"))?;
    let ws = workspace
        .canonicalize()
        .map_err(|e| format!("workspace error: {e}"))?;
    if !canon.starts_with(&ws) {
        return Err("path escapes workspace".into());
    }
    Ok(canon)
}

pub async fn execute(
    workspace: &Path,
    name: &str,
    args: &Value,
    auto_approve: bool,
    headless: bool,
    approve: Option<&mut dyn FnMut(&str) -> bool>,
    pending_edits: &mut Vec<crate::review_cmd::PendingEdit>,
    mcp: Option<&crate::mcp_client::McpHub>,
) -> Result<String, String> {
    let policy = crate::policy_cmd::enforce_tool_policy(
        workspace, name, args, headless, auto_approve, approve,
    );
    let policy_label = policy
        .as_ref()
        .map(|p| p.decision.as_str())
        .unwrap_or("DENY");
    if let Err(e) = &policy {
        crate::audit_log::record_tool(workspace, name, policy_label, "denied", Some(&e));
        return Err(e.clone());
    }
    let policy_eval = policy.unwrap();
    let run_result = execute_inner(workspace, name, args, auto_approve, pending_edits, mcp).await;
    let outcome = if run_result.is_ok() { "ok" } else { "error" };
    crate::audit_log::record_tool(
        workspace,
        name,
        policy_eval.decision.as_str(),
        outcome,
        run_result.as_ref().err().map(|s| s.as_str()),
    );
    run_result
}

async fn execute_inner(
    workspace: &Path,
    name: &str,
    args: &Value,
    auto_approve: bool,
    pending_edits: &mut Vec<crate::review_cmd::PendingEdit>,
    mcp: Option<&crate::mcp_client::McpHub>,
) -> Result<String, String> {
    if name.starts_with("mcp_") {
        let hub = mcp.ok_or_else(|| "MCP tools are not configured".to_string())?;
        return hub.invoke(name, args);
    }
    match name {
        "read_file" => {
            let rel = arg_str(args, "path")?;
            let path = resolve_in_workspace(workspace, &rel)?;
            let data = fs::read(&path).map_err(|e| e.to_string())?;
            if data.len() > MAX_READ {
                return Ok(format!(
                    "(truncated {} bytes)\n{}",
                    MAX_READ,
                    String::from_utf8_lossy(&data[..MAX_READ])
                ));
            }
            Ok(String::from_utf8_lossy(&data).into_owned())
        }
        "list_directory" => {
            let rel = arg_str(args, "path").unwrap_or_else(|_| ".".into());
            let path = resolve_in_workspace(workspace, &rel)?;
            let mut names = Vec::new();
            for entry in fs::read_dir(&path).map_err(|e| e.to_string())? {
                let entry = entry.map_err(|e| e.to_string())?;
                names.push(entry.file_name().to_string_lossy().into_owned());
            }
            names.sort();
            Ok(names.join("\n") + "\n")
        }
        "grep_search" => {
            let pattern = arg_str(args, "pattern")?;
            let sub = arg_str(args, "path").unwrap_or_else(|_| ".".into());
            let root = resolve_in_workspace(workspace, &sub)?;
            let re = Regex::new(&pattern).map_err(|e| format!("bad regex: {e}"))?;
            let mut out = Vec::new();
            for entry in WalkDir::new(&root).into_iter().filter_map(|e| e.ok()) {
                if !entry.file_type().is_file() {
                    continue;
                }
                let p = entry.path();
                if is_binary_name(p) {
                    continue;
                }
                let text = match fs::read_to_string(p) {
                    Ok(t) => t,
                    Err(_) => continue,
                };
                for (i, line) in text.lines().enumerate() {
                    if re.is_match(line) {
                        out.push(format!(
                            "{}:{}:{}",
                            strip_prefix(workspace, p),
                            i + 1,
                            line
                        ));
                        if out.len() >= MAX_GREP_MATCHES {
                            out.push("… (truncated)".into());
                            return Ok(out.join("\n") + "\n");
                        }
                    }
                }
            }
            Ok(if out.is_empty() {
                "no matches\n".into()
            } else {
                out.join("\n") + "\n"
            })
        }
        "codebase_search" => {
            let query = arg_str(args, "query")?;
            let top_k = args.get("topK").and_then(|v| v.as_u64()).unwrap_or(8) as usize;
            crate::index_search::codebase_search(workspace, &query, top_k).await
        }
        "search_docs" => {
            let query = arg_str(args, "query")?.to_lowercase();
            let mut hits = Vec::new();
            for rel in ["docs", ".champ/rules", ".champ/skills", "ARCHITECTURE.md"] {
                let root = workspace.join(rel);
                if !root.exists() {
                    continue;
                }
                if root.is_file() {
                    let parent = root.parent().unwrap_or(workspace).to_path_buf();
                    let name = root.file_name().unwrap().to_string_lossy().into_owned();
                    grep_name_under(&parent, &name, &query, workspace, &mut hits)?;
                } else {
                    grep_tree(&root, &query, workspace, &mut hits)?;
                }
            }
            Ok(if hits.is_empty() {
                "no doc matches\n".into()
            } else {
                hits.join("\n") + "\n"
            })
        }
        "architecture_overview" => {
            let path = workspace.join("docs/ARCHITECTURE.md");
            if !path.exists() {
                return Ok("docs/ARCHITECTURE.md not found in workspace\n".into());
            }
            let text = fs::read_to_string(&path).map_err(|e| e.to_string())?;
            let mut preview: String = text.chars().take(12_000).collect();
            if let Some(blurb) = crate::index_cmd::index_metadata_blurb(workspace) {
                preview.push_str("\n\n");
                preview.push_str(&blurb);
            }
            Ok(preview + "\n")
        }
        "jira_search" => {
            let jql = arg_str(args, "jql")?;
            let max = args
                .get("max_results")
                .and_then(|v| v.as_u64())
                .unwrap_or(10) as u32;
            jira_search(&jql, max).await
        }
        "confluence_search" => {
            let cql = arg_str(args, "cql")?;
            let limit = args.get("limit").and_then(|v| v.as_u64()).unwrap_or(10) as u32;
            confluence_search(&cql, limit).await
        }
        "write_file" => {
            let rel = arg_str(args, "path")?;
            let content = arg_str(args, "content")?;
            let path = resolve_in_workspace(workspace, &rel)?;
            let old_content = fs::read_to_string(&path).unwrap_or_default();
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
            fs::write(&path, content.as_bytes()).map_err(|e| e.to_string())?;
            let rel_stored = strip_prefix(workspace, &path);
            pending_edits.push(crate::review_cmd::PendingEdit {
                path: rel_stored.clone(),
                old_content,
                new_content: content.clone(),
            });
            Ok(format!("wrote {}\n", rel_stored))
        }
        "edit_file" => {
            let rel = arg_str(args, "path")?;
            let old = arg_str(args, "old_string")?;
            let new = arg_str(args, "new_string")?;
            let path = resolve_in_workspace(workspace, &rel)?;
            let text = fs::read_to_string(&path).map_err(|e| e.to_string())?;
            if !text.contains(&old) {
                return Err("old_string not found".into());
            }
            let updated = text.replacen(&old, &new, 1);
            fs::write(&path, &updated).map_err(|e| e.to_string())?;
            let rel_stored = strip_prefix(workspace, &path);
            pending_edits.push(crate::review_cmd::PendingEdit {
                path: rel_stored.clone(),
                old_content: text,
                new_content: updated,
            });
            Ok(format!("edited {}\n", rel_stored))
        }
        "git_status" => {
            run_shell(workspace, "git status --short").await
        }
        "git_diff" => {
            let rel = arg_str(args, "path").unwrap_or_else(|_| ".".into());
            let path = resolve_in_workspace(workspace, &rel)?;
            let rel_path = strip_prefix(workspace, &path);
            let quoted = shell_quote(&rel_path);
            let stat = run_shell(workspace, "git diff --stat").await?;
            let diff = run_shell(workspace, &format!("git diff -- {quoted}")).await?;
            let mut combined = format!("=== diff --stat ===\n{stat}=== diff {rel_path} ===\n{diff}");
            if combined.len() > MAX_GIT_DIFF {
                combined = truncate_utf8(&combined, MAX_GIT_DIFF);
            }
            Ok(combined)
        }
        "git_log" => {
            let n = args.get("n").and_then(|v| v.as_u64()).unwrap_or(20).min(500);
            let cmd = format!("git log --oneline -n {n}");
            run_shell(workspace, &cmd).await
        }
        "run_terminal_cmd" => {
            if !auto_approve {
                return Err("run_terminal_cmd requires --yes or supervised approval".into());
            }
            let command = arg_str(args, "command")?;
            let SandboxCheck { allowed, reason } = check_command(&command);
            if !allowed {
                return Err(reason.unwrap_or_else(|| "blocked".into()));
            }
            run_shell(workspace, &command).await
        }
        other => Err(format!("unknown tool: {other}")),
    }
}

fn arg_str(args: &Value, key: &str) -> Result<String, String> {
    args.get(key)
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
        .ok_or_else(|| format!("missing arg {key}"))
}

fn is_binary_name(path: &Path) -> bool {
    matches!(
        path.extension().and_then(|e| e.to_str()),
        Some("png" | "jpg" | "jpeg" | "gif" | "wasm" | "zip" | "gz" | "bin" | "node")
    )
}

fn strip_prefix(workspace: &Path, path: &Path) -> String {
    path.strip_prefix(workspace)
        .unwrap_or(path)
        .to_string_lossy()
        .into_owned()
}

fn grep_tree(root: &Path, query: &str, workspace: &Path, hits: &mut Vec<String>) -> Result<(), String> {
    for entry in WalkDir::new(root)
        .into_iter()
        .filter_entry(|e| !e.file_name().to_string_lossy().starts_with('.'))
        .filter_map(|e| e.ok())
    {
        if !entry.file_type().is_file() {
            continue;
        }
        let p = entry.path();
        if p.extension().and_then(|x| x.to_str()) != Some("md") {
            continue;
        }
        let text = match fs::read_to_string(p) {
            Ok(t) => t,
            Err(_) => continue,
        };
        for (i, line) in text.lines().enumerate() {
            if line.to_lowercase().contains(query) {
                hits.push(format!(
                    "{}:{}:{}",
                    strip_prefix(workspace, p),
                    i + 1,
                    line.trim()
                ));
                if hits.len() >= 40 {
                    return Ok(());
                }
            }
        }
    }
    Ok(())
}

fn grep_name_under(
    parent: &Path,
    name: &str,
    query: &str,
    workspace: &Path,
    hits: &mut Vec<String>,
) -> Result<(), String> {
    let p = parent.join(name);
    if !p.is_file() {
        return Ok(());
    }
    let text = fs::read_to_string(&p).map_err(|e| e.to_string())?;
    for (i, line) in text.lines().enumerate() {
        if line.to_lowercase().contains(query) {
            hits.push(format!("{}:{}:{}", strip_prefix(workspace, &p), i + 1, line.trim()));
        }
    }
    Ok(())
}

async fn run_shell(workspace: &Path, command: &str) -> Result<String, String> {
    let out = tokio::process::Command::new("sh")
        .arg("-c")
        .arg(command)
        .current_dir(workspace)
        .output()
        .await
        .map_err(|e| e.to_string())?;
    let mut text = String::new();
    text.push_str(&String::from_utf8_lossy(&out.stdout));
    if !out.stderr.is_empty() {
        text.push_str("\nstderr:\n");
        text.push_str(&String::from_utf8_lossy(&out.stderr));
    }
    text.push_str(&format!("\nexit={}\n", out.status.code().unwrap_or(-1)));
    Ok(text)
}

/// Returns true when path has no parent `..` after joining workspace.
pub fn is_safe_rel(rel: &str) -> bool {
    let p = Path::new(rel);
    !p.components().any(|c| matches!(c, Component::ParentDir))
}

fn shell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\"'\"'"))
}

fn truncate_utf8(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_string();
    }
    let mut end = max;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}\n… (truncated, {} bytes total)\n", &s[..end], s.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shell_quote_escapes_single_quotes() {
        assert_eq!(shell_quote("foo"), "'foo'");
        assert_eq!(shell_quote("it's"), "'it'\"'\"'s'");
    }

    #[test]
    fn tool_specs_include_git_read_only_tools() {
        let names: Vec<String> = tool_specs(true, None)
            .iter()
            .filter_map(|t| {
                t.get("function")?
                    .get("name")?
                    .as_str()
                    .map(|s| s.to_string())
            })
            .collect();
        assert!(names.contains(&"git_status".into()));
        assert!(names.contains(&"git_diff".into()));
        assert!(names.contains(&"git_log".into()));
    }
}