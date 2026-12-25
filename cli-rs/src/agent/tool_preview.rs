//! Structured tool previews for interactive approval (parity with extension tool contracts).

use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ToolPreview {
    #[serde(rename = "type")]
    pub preview_type: String,
    pub content: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_paths: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub isolation: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub network_restricted: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
}

impl ToolPreview {
    pub fn diff(content: impl Into<String>, label: impl Into<String>, paths: Vec<String>) -> Self {
        Self {
            preview_type: "diff".into(),
            content: content.into(),
            label: Some(label.into()),
            category: Some("file_edit".into()),
            target_paths: Some(paths),
            cwd: None,
            isolation: None,
            network_restricted: None,
            warning: None,
        }
    }

    pub fn command(
        command: impl Into<String>,
        cwd: Option<String>,
        category: &str,
    ) -> Self {
        let (isolation, network_restricted, warning) = if category == "shell" {
            shell_isolation_preview()
        } else {
            (None, None, None)
        };
        Self {
            preview_type: "command".into(),
            content: command.into(),
            label: Some("shell command".into()),
            category: Some(category.into()),
            target_paths: None,
            cwd,
            isolation,
            network_restricted,
            warning,
        }
    }
}

#[derive(Debug, Clone)]
pub struct ApprovalRequest {
    pub tool_name: String,
    pub args_json: String,
    pub preview: Option<ToolPreview>,
    pub policy_reason: String,
    pub allow_session_cache: bool,
}

impl ApprovalRequest {
    pub fn new(
        tool_name: &str,
        args: &Value,
        policy_reason: impl Into<String>,
        preview: Option<ToolPreview>,
    ) -> Self {
        Self {
            tool_name: tool_name.to_string(),
            args_json: args.to_string(),
            preview,
            policy_reason: policy_reason.into(),
            allow_session_cache: true,
        }
    }

    pub fn with_session_cache(mut self, allow: bool) -> Self {
        self.allow_session_cache = allow;
        self
    }

    /// Legacy single-line prompt (stdin / logs).
    pub fn legacy_prompt(&self) -> String {
        format!(
            "Allow {} with args {}?",
            self.tool_name,
            truncate_chars(&self.args_json, 400)
        )
    }
}

pub fn request_tool_approval(
    headless: bool,
    approve: Option<&mut (dyn FnMut(&ApprovalRequest) -> bool + Send)>,
    req: &ApprovalRequest,
) -> bool {
    match approve {
        Some(cb) if !headless => cb(req),
        _ => false,
    }
}

pub fn build_tool_preview(workspace: &Path, name: &str, args: &Value) -> Option<ToolPreview> {
    match name {
        "write_file" | "create_file" => preview_write(workspace, args),
        "edit_file" => preview_edit(workspace, args),
        "apply_hunks" => preview_hunks(workspace, args),
        "delete_file" => preview_delete(workspace, args),
        "run_terminal_cmd" => preview_shell(workspace, args),
        "git" => preview_git(args),
        _ if name.starts_with("mcp_") => Some(ToolPreview {
            preview_type: "command".into(),
            content: args.to_string(),
            label: Some(name.to_string()),
            category: Some("mcp".into()),
            target_paths: None,
            cwd: None,
            isolation: None,
            network_restricted: None,
            warning: None,
        }),
        _ => None,
    }
}

fn shell_isolation_preview() -> (Option<String>, Option<bool>, Option<String>) {
    let allow_net = std::env::var("CHAMP_ISOLATION_ALLOW_NETWORK")
        .ok()
        .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
    match super::jobs::os_isolation_mode() {
        super::jobs::OsIsolationMode::Required => match super::jobs::probe_bwrap_isolation() {
            Ok(ver) => (
                Some(format!("sandbox ({ver}, required)")),
                Some(!allow_net),
                None,
            ),
            Err(reason) => (
                Some("unavailable (fail-closed)".into()),
                None,
                Some(reason),
            ),
        },
        super::jobs::OsIsolationMode::Disabled => (
            Some("host shell (sandbox off)".into()),
            Some(false),
            None,
        ),
        super::jobs::OsIsolationMode::Auto => {
            let (active, label) = super::jobs::sandbox_status();
            if active {
                (
                    Some(format!("sandbox — {label}")),
                    Some(!allow_net),
                    None,
                )
            } else {
                (
                    Some(format!("host shell — {label}")),
                    Some(false),
                    None,
                )
            }
        }
    }
}

fn preview_write(workspace: &Path, args: &Value) -> Option<ToolPreview> {
    let rel = arg_str(args, "path")?;
    let content = arg_str(args, "content").unwrap_or_default();
    let path = workspace.join(rel.strip_prefix('/').unwrap_or(rel));
    let old = fs::read_to_string(&path).unwrap_or_default();
    let diff = format_line_diff(&old, content);
    Some(ToolPreview::diff(
        diff,
        format!("write {}", rel),
        vec![rel.to_string()],
    ))
}

fn preview_edit(workspace: &Path, args: &Value) -> Option<ToolPreview> {
    let rel = arg_str(args, "path")?;
    let old_snip = arg_str(args, "old_string")
        .or_else(|| arg_str(args, "old_content"))
        .unwrap_or_default();
    if old_snip.is_empty() {
        return None;
    }
    let new_snip = arg_str(args, "new_string")
        .or_else(|| arg_str(args, "new_content"))
        .unwrap_or_default();
    let replace_all = args
        .get("replace_all")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let path = workspace.join(rel.strip_prefix('/').unwrap_or(rel));
    let text = fs::read_to_string(&path).ok()?;
    let updated = if replace_all {
        text.replace(old_snip, new_snip)
    } else {
        text.replacen(old_snip, new_snip, 1)
    };
    let diff = format_line_diff(&text, &updated);
    Some(ToolPreview::diff(
        diff,
        format!("edit {}", rel),
        vec![rel.to_string()],
    ))
}

fn preview_hunks(workspace: &Path, args: &Value) -> Option<ToolPreview> {
    let rel = arg_str(args, "path")?;
    let path = workspace.join(rel.strip_prefix('/').unwrap_or(rel));
    let orig = fs::read_to_string(&path).ok()?;
    let mut updated = orig.clone();
    let hunks = args.get("hunks")?.as_array()?;
    for h in hunks {
        let old = h.get("old_string")?.as_str()?;
        if old.is_empty() {
            return None;
        }
        let new = h.get("new_string")?.as_str()?;
        if updated.contains(old) {
            updated = updated.replacen(old, new, 1);
        }
    }
    let diff = format_line_diff(&orig, &updated);
    Some(ToolPreview::diff(
        diff,
        format!("apply_hunks {}", rel),
        vec![rel.to_string()],
    ))
}

fn preview_delete(workspace: &Path, args: &Value) -> Option<ToolPreview> {
    let rel = arg_str(args, "path")?;
    let path = workspace.join(rel.strip_prefix('/').unwrap_or(rel));
    let old = fs::read_to_string(&path).unwrap_or_default();
    let mut content = String::new();
    for line in old.lines().take(40) {
        content.push('-');
        content.push_str(line);
        content.push('\n');
    }
    if old.lines().count() > 40 {
        content.push_str("... [truncated]\n");
    }
    Some(ToolPreview {
        preview_type: "diff".into(),
        content,
        label: Some(format!("delete {}", rel)),
        category: Some("file_edit".into()),
        target_paths: Some(vec![rel.to_string()]),
        cwd: None,
        isolation: None,
        network_restricted: None,
        warning: Some("This file will be removed.".into()),
    })
}

fn preview_shell(workspace: &Path, args: &Value) -> Option<ToolPreview> {
    let command = arg_str(args, "command")?;
    let cwd = args
        .get("cwd")
        .and_then(|v| v.as_str())
        .map(str::to_string)
        .unwrap_or_else(|| workspace.display().to_string());
    Some(ToolPreview::command(command, Some(cwd), "shell"))
}

fn preview_git(args: &Value) -> Option<ToolPreview> {
    let action = arg_str(args, "action").unwrap_or("git");
    Some(ToolPreview::command(
        args.to_string(),
        None,
        if action.contains("commit") || action.contains("push") {
            "git_write"
        } else {
            "git"
        },
    ))
}

fn format_line_diff(old: &str, new: &str) -> String {
    let mut out = String::new();
    let max_lines = 40usize;
    for line in old.lines().take(max_lines) {
        out.push('-');
        out.push_str(line);
        out.push('\n');
    }
    if old.lines().count() > max_lines {
        out.push_str("...\n");
    }
    for line in new.lines().take(max_lines) {
        out.push('+');
        out.push_str(line);
        out.push('\n');
    }
    if new.lines().count() > max_lines {
        out.push_str("... [truncated]\n");
    }
    out
}

fn arg_str<'a>(args: &'a Value, key: &str) -> Option<&'a str> {
    args.get(key).and_then(|v| v.as_str())
}

fn truncate_chars(s: &str, max: usize) -> String {
    let count = s.chars().count();
    if count <= max {
        return s.to_string();
    }
    format!("{}…", s.chars().take(max).collect::<String>())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::fs;

    #[test]
    fn preview_write_shows_diff_lines() {
        let dir = std::env::temp_dir().join(format!("champ-preview-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("a.txt"), "old line\n").unwrap();
        let pv = build_tool_preview(&dir, "write_file", &json!({"path": "a.txt", "content": "new line\n"}))
            .unwrap();
        assert_eq!(pv.preview_type, "diff");
        assert!(pv.content.contains("-old line"));
        assert!(pv.content.contains("+new line"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn preview_serializes_for_rpc() {
        let pv = ToolPreview::command("echo hi", Some("/tmp".into()), "shell");
        let v = serde_json::to_value(&pv).unwrap();
        assert_eq!(v.get("type").and_then(|x| x.as_str()), Some("command"));
        assert!(v.get("cwd").is_some());
    }
}