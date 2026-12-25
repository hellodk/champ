//! Structured tool previews for interactive approval (parity with extension tool contracts).

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Honest placeholder used whenever a preview cannot validate its target path.
pub const PREVIEW_UNAVAILABLE: &str =
    "Preview unavailable — path not validated or outside workspace.";

/// Maximum removed/added lines rendered in a file diff before truncation is flagged.
pub const MAX_PREVIEW_DIFF_LINES: usize = 40;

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
    /// True only when the preview content came from a validated workspace path.
    pub trusted: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub validation_error: Option<String>,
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
            trusted: true,
            validation_error: None,
        }
    }

    pub fn command(command: impl Into<String>, cwd: Option<String>, category: &str) -> Self {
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
            trusted: true,
            validation_error: None,
        }
    }

    /// Fail-closed preview returned when path validation or edit planning fails.
    pub fn unavailable(
        operation: &str,
        rel: &str,
        reason: impl Into<String>,
    ) -> Self {
        Self {
            preview_type: "diff".into(),
            content: PREVIEW_UNAVAILABLE.into(),
            label: Some(format!("{operation} {rel}")),
            category: Some("file_edit".into()),
            target_paths: Some(vec![rel.to_string()]),
            cwd: None,
            isolation: None,
            network_restricted: None,
            warning: Some(PREVIEW_UNAVAILABLE.into()),
            trusted: false,
            validation_error: Some(reason.into()),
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
    build_tool_preview_with_owns(workspace, name, args, None)
}

/// Build a preview using the exact same path validators as tool execution.
/// `allowed_write_paths` is the effective agent `owns` restriction for this turn.
pub fn build_tool_preview_with_owns(
    workspace: &Path,
    name: &str,
    args: &Value,
    allowed_write_paths: Option<&[String]>,
) -> Option<ToolPreview> {
    let pv = match name {
        "write_file" | "create_file" => {
            preview_write(workspace, args, allowed_write_paths)
        }
        "edit_file" => preview_edit(workspace, args, allowed_write_paths),
        "apply_hunks" => preview_hunks(workspace, args, allowed_write_paths),
        "delete_file" => preview_delete(workspace, args, allowed_write_paths),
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
            trusted: true,
            validation_error: None,
        }),
        _ => None,
    }?;
    Some(sanitize_preview(pv))
}

/// Scrub every user-visible preview field before it reaches TUI or RPC.
fn sanitize_preview(mut pv: ToolPreview) -> ToolPreview {
    pv.content = crate::security::scrub_secrets_in_text(&pv.content);
    if let Some(label) = pv.label.take() {
        pv.label = Some(crate::security::scrub_secrets_unbounded(&label));
    }
    if let Some(warning) = pv.warning.take() {
        pv.warning = Some(crate::security::scrub_secrets_unbounded(&warning));
    }
    if let Some(cwd) = pv.cwd.take() {
        pv.cwd = Some(crate::security::scrub_secrets_unbounded(&cwd));
    }
    if let Some(paths) = pv.target_paths.take() {
        pv.target_paths = Some(
            paths
                .into_iter()
                .map(|p| crate::security::scrub_secrets_unbounded(&p))
                .collect(),
        );
    }
    pv
}

/// Validate a write target with the exact execution-path rules before any file read.
#[allow(clippy::result_large_err)]
fn validate_preview_path(
    workspace: &Path,
    rel: &str,
    operation: &str,
    allowed_write_paths: Option<&[String]>,
) -> Result<PathBuf, ToolPreview> {
    let path = super::tools::resolve_in_workspace_for_write(workspace, rel)
        .map_err(|reason| ToolPreview::unavailable(operation, rel, reason))?;
    super::tools::check_protected_write_path(workspace, &path)
        .map_err(|reason| ToolPreview::unavailable(operation, rel, reason))?;
    super::tools::check_allowed_write_path(workspace, &path, allowed_write_paths)
        .map_err(|reason| ToolPreview::unavailable(operation, rel, reason))?;
    Ok(path)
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
                (Some(format!("sandbox — {label}")), Some(!allow_net), None)
            } else {
                (Some(format!("host shell — {label}")), Some(false), None)
            }
        }
    }
}

fn diff_preview(
    operation: &str,
    rel: &str,
    old: &str,
    new: &str,
    extra_warning: Option<String>,
) -> ToolPreview {
    let (diff, truncated) = format_unified_diff(old, new);
    let mut warnings = Vec::new();
    if truncated {
        warnings.push(format!(
            "Preview truncated: showing first {MAX_PREVIEW_DIFF_LINES} removed and {MAX_PREVIEW_DIFF_LINES} added lines (not a unified diff)."
        ));
    }
    if let Some(w) = extra_warning {
        warnings.push(w);
    }
    let mut pv = ToolPreview::diff(diff, format!("{operation} {rel}"), vec![rel.to_string()]);
    if !warnings.is_empty() {
        pv.warning = Some(warnings.join(" "));
    }
    pv
}

fn preview_write(
    workspace: &Path,
    args: &Value,
    allowed_write_paths: Option<&[String]>,
) -> Option<ToolPreview> {
    let rel = arg_str(args, "path")?;
    let content = arg_str(args, "content").unwrap_or_default();
    match validate_preview_path(workspace, rel, "write", allowed_write_paths) {
        Ok(_) => {}
        Err(pv) => return Some(pv),
    }
    let old = crate::agent::tools::read_contained_text(workspace, rel).unwrap_or_default();
    Some(diff_preview("write", rel, &old, content, None))
}

fn preview_edit(
    workspace: &Path,
    args: &Value,
    allowed_write_paths: Option<&[String]>,
) -> Option<ToolPreview> {
    let rel = arg_str(args, "path")?;
    let old_snip = arg_str(args, "old_string")
        .or_else(|| arg_str(args, "old_content"))
        .unwrap_or_default();
    if old_snip.is_empty() {
        return Some(ToolPreview::unavailable(
            "edit",
            rel,
            "old_string cannot be empty",
        ));
    }
    let new_snip = arg_str(args, "new_string")
        .or_else(|| arg_str(args, "new_content"))
        .unwrap_or_default();
    let replace_all = args
        .get("replace_all")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    match validate_preview_path(workspace, rel, "edit", allowed_write_paths) {
        Ok(_) => {}
        Err(pv) => return Some(pv),
    }
    let Ok(text) = crate::agent::tools::read_contained_text(workspace, rel) else {
        return Some(ToolPreview::unavailable("edit", rel, "cannot read target file"));
    };
    if !text.contains(old_snip) {
        return Some(ToolPreview::unavailable("edit", rel, "old_string not found"));
    }
    let updated = if replace_all {
        text.replace(old_snip, new_snip)
    } else {
        text.replacen(old_snip, new_snip, 1)
    };
    Some(diff_preview("edit", rel, &text, &updated, None))
}

fn preview_hunks(
    workspace: &Path,
    args: &Value,
    allowed_write_paths: Option<&[String]>,
) -> Option<ToolPreview> {
    let rel = arg_str(args, "path")?;
    match validate_preview_path(workspace, rel, "apply_hunks", allowed_write_paths) {
        Ok(_) => {}
        Err(pv) => return Some(pv),
    }
    let Ok(orig) = crate::agent::tools::read_contained_text(workspace, rel) else {
        return Some(ToolPreview::unavailable(
            "apply_hunks",
            rel,
            "cannot read target file",
        ));
    };
    let Some(hunks) = args.get("hunks").and_then(|v| v.as_array()) else {
        return Some(ToolPreview::unavailable(
            "apply_hunks",
            rel,
            "missing arg hunks",
        ));
    };
    match plan_hunks(&orig, hunks) {
        Ok(updated) => Some(diff_preview("apply_hunks", rel, &orig, &updated, None)),
        Err(reason) => {
            let mut pv = ToolPreview::unavailable("apply_hunks", rel, reason.clone());
            if reason.contains("old_string not found") {
                pv.warning = Some("Preview incomplete: 1 hunk(s) did not match target content.".into());
            }
            Some(pv)
        }
    }
}

fn preview_delete(
    workspace: &Path,
    args: &Value,
    allowed_write_paths: Option<&[String]>,
) -> Option<ToolPreview> {
    let rel = arg_str(args, "path")?;
    let path = match validate_preview_path(workspace, rel, "delete", allowed_write_paths) {
        Ok(p) => p,
        Err(pv) => return Some(pv),
    };
    if path.is_dir() {
        return Some(ToolPreview::unavailable(
            "delete",
            rel,
            "delete_file only removes files, not directories",
        ));
    }
    let old = crate::agent::tools::read_contained_text(workspace, rel).unwrap_or_default();
    Some(diff_preview(
        "delete",
        rel,
        &old,
        "",
        Some("This file will be removed.".into()),
    ))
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

/// Shared patch planner for `apply_hunks` preview and execution.
/// Rejects zero or multiple matches against the evolving content after each hunk.
pub(crate) fn plan_hunks(original: &str, hunks: &[Value]) -> Result<String, String> {
    let mut updated = original.to_string();
    for (idx, h) in hunks.iter().enumerate() {
        let old = h
            .get("old_string")
            .and_then(|v| v.as_str())
            .ok_or_else(|| format!("hunk {idx} missing old_string"))?;
        if old.is_empty() {
            return Err(format!("hunk {idx}: old_string cannot be empty"));
        }
        let new = h
            .get("new_string")
            .and_then(|v| v.as_str())
            .ok_or_else(|| format!("hunk {idx} missing new_string"))?;
        let matches = updated.matches(old).count();
        if matches == 0 {
            return Err(format!("hunk {idx}: old_string not found"));
        }
        if matches > 1 {
            return Err(format!(
                "hunk {idx}: Ambiguous match ({matches} occurrences of old_string); provide a longer unique old_string"
            ));
        }
        updated = updated.replacen(old, new, 1);
    }
    Ok(updated)
}

/// Build a minimal unified diff via line-level LCS, bounded to avoid unbounded work.
/// Returns `(diff, truncated)` where `truncated` reports exceeded display limits.
fn format_unified_diff(old: &str, new: &str) -> (String, bool) {
    const MAX_DIFF_INPUT_LINES: usize = 200;
    let old_lines: Vec<&str> = old.lines().collect();
    let new_lines: Vec<&str> = new.lines().collect();
    let input_truncated =
        old_lines.len() > MAX_DIFF_INPUT_LINES || new_lines.len() > MAX_DIFF_INPUT_LINES;
    let o = &old_lines[..old_lines.len().min(MAX_DIFF_INPUT_LINES)];
    let n = &new_lines[..new_lines.len().min(MAX_DIFF_INPUT_LINES)];

    // LCS length table for minimal edit script.
    let mut dp = vec![vec![0usize; n.len() + 1]; o.len() + 1];
    for i in (0..o.len()).rev() {
        for j in (0..n.len()).rev() {
            dp[i][j] = if o[i] == n[j] {
                dp[i + 1][j + 1] + 1
            } else {
                dp[i + 1][j].max(dp[i][j + 1])
            };
        }
    }
    #[derive(Clone, Copy)]
    enum Op<'a> {
        Ctx(&'a str),
        Del(&'a str),
        Add(&'a str),
    }
    let mut ops: Vec<Op<'_>> = Vec::with_capacity(o.len() + n.len());
    let (mut i, mut j) = (0usize, 0usize);
    while i < o.len() && j < n.len() {
        if o[i] == n[j] {
            ops.push(Op::Ctx(o[i]));
            i += 1;
            j += 1;
        } else if dp[i + 1][j] >= dp[i][j + 1] {
            ops.push(Op::Del(o[i]));
            i += 1;
        } else {
            ops.push(Op::Add(n[j]));
            j += 1;
        }
    }
    while i < o.len() {
        ops.push(Op::Del(o[i]));
        i += 1;
    }
    while j < n.len() {
        ops.push(Op::Add(n[j]));
        j += 1;
    }
    let removed = ops
        .iter()
        .filter(|op| matches!(op, Op::Del(_)))
        .count();
    let added = ops
        .iter()
        .filter(|op| matches!(op, Op::Add(_)))
        .count();
    let truncated = input_truncated
        || removed > MAX_PREVIEW_DIFF_LINES
        || added > MAX_PREVIEW_DIFF_LINES;

    let mut out = format!("@@ -1,{} +1,{} @@\n", o.len(), n.len());
    if !truncated {
        for op in ops {
            match op {
                Op::Ctx(l) => {
                    out.push(' ');
                    out.push_str(l);
                }
                Op::Del(l) => {
                    out.push('-');
                    out.push_str(l);
                }
                Op::Add(l) => {
                    out.push('+');
                    out.push_str(l);
                }
            }
            out.push('\n');
        }
    } else {
        let mut removed_left = MAX_PREVIEW_DIFF_LINES;
        let mut added_left = MAX_PREVIEW_DIFF_LINES;
        for op in ops {
            match op {
                Op::Del(l) if removed_left > 0 => {
                    out.push('-');
                    out.push_str(l);
                    out.push('\n');
                    removed_left -= 1;
                }
                Op::Add(l) if added_left > 0 => {
                    out.push('+');
                    out.push_str(l);
                    out.push('\n');
                    added_left -= 1;
                }
                _ => {}
            }
        }
        out.push_str("... [truncated]\n");
    }
    (out, truncated)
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
        let pv = build_tool_preview(
            &dir,
            "write_file",
            &json!({"path": "a.txt", "content": "new line\n"}),
        )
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

    fn preview_fixture_ws(tag: &str) -> std::path::PathBuf {
        let root = std::env::temp_dir().join(format!("champ-preview552-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("ws/.champ")).unwrap();
        fs::write(
            root.join("secret-outside.txt"),
            "SENTINEL_OUTSIDE_SECRET_LINE\n",
        )
        .unwrap();
        fs::write(
            root.join("ws/.champ/policy.json"),
            "SENTINEL_PROTECTED_POLICY_LINE\n",
        )
        .unwrap();
        fs::write(root.join("ws/ok.txt"), "old line\n").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(
            root.join("secret-outside.txt"),
            root.join("ws/escape.txt"),
        )
        .unwrap();
        root
    }

    #[test]
    fn rejected_preview_paths_leak_no_file_bytes() {
        let root = preview_fixture_ws("reject");
        let ws = root.join("ws");
        let outside_abs = root.join("secret-outside.txt").display().to_string();
        let cases = vec![
            ("../../secret-outside.txt", "write_file"),
            (outside_abs.as_str(), "write_file"),
            ("escape.txt", "write_file"),
            (".champ/policy.json", "edit_file"),
            (".champ/policy.json", "apply_hunks"),
            (".champ/policy.json", "delete_file"),
            ("../../secret-outside.txt", "delete_file"),
        ];
        for (path, tool) in cases {
            let args = match tool {
                "write_file" => json!({"path": path, "content": "replacement\n"}),
                "edit_file" => json!({"path": path, "old_string": "SENTINEL", "new_string": "x"}),
                "apply_hunks" => json!({"path": path, "hunks": [{"old_string": "SENTINEL", "new_string": "x"}]}),
                _ => json!({"path": path}),
            };
            let pv = build_tool_preview(&ws, tool, &args)
                .unwrap_or_else(|| panic!("expected unavailable preview for {tool} {path}"));
            assert_eq!(pv.content, super::PREVIEW_UNAVAILABLE, "{tool} {path}");
            assert_eq!(pv.warning.as_deref(), Some(super::PREVIEW_UNAVAILABLE));
            assert!(!pv.trusted, "{tool} {path} must not be trusted");
            assert!(pv.validation_error.is_some(), "{tool} {path}");
            assert!(!pv.content.contains("SENTINEL"), "{tool} {path}");
            assert!(!pv.warning.unwrap_or_default().contains("SENTINEL"));
        }
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn valid_preview_redacts_secret_looking_lines() {
        let root = preview_fixture_ws("secrets");
        let ws = root.join("ws");
        let secret = format!("sk-proj-{}", "A".repeat(24));
        fs::write(ws.join("keys.txt"), format!("api_key = {secret}\n")).unwrap();
        let pv = build_tool_preview(
            &ws,
            "write_file",
            &json!({"path": "keys.txt", "content": "api_key = [removed]\n"}),
        )
        .unwrap();
        assert!(pv.trusted);
        assert!(pv.validation_error.is_none());
        assert!(pv.content.contains("[REDACTED]"), "got: {}", pv.content);
        assert!(!pv.content.contains(&secret));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn rpc_approval_required_preview_uses_untrusted_unavailable_shape() {
        let root = preview_fixture_ws("rpc");
        let ws = root.join("ws");
        let pv = build_tool_preview(
            &ws,
            "write_file",
            &json!({"path": "../../secret-outside.txt", "content": "x"}),
        )
        .unwrap();
        let event = json!({
            "method": "approval.required",
            "params": {
                "token": "approval-1",
                "tool": "write_file",
                "preview": pv
            }
        });
        let preview = &event["params"]["preview"];
        assert_eq!(preview["content"], super::PREVIEW_UNAVAILABLE);
        assert_eq!(preview["trusted"], false);
        assert!(preview["validationError"].is_string());
        assert!(!event.to_string().contains("SENTINEL"));
        let _ = fs::remove_dir_all(&root);
    }

    fn preview_removed_and_added(content: &str) -> (Vec<&str>, Vec<&str>) {
        let removed = content
            .lines()
            .filter(|l| l.starts_with('-'))
            .map(|l| &l[1..])
            .collect::<Vec<_>>();
        let added = content
            .lines()
            .filter(|l| l.starts_with('+'))
            .map(|l| &l[1..])
            .collect::<Vec<_>>();
        (removed, added)
    }

    #[test]
    fn preview_diff_matches_actual_transformation_for_all_file_tools() {
        let root = preview_fixture_ws("parity557");
        let ws = root.join("ws");
        let orig = "alpha\nbeta\ngamma\n";
        fs::write(ws.join("target.txt"), orig).unwrap();

        let edit_args = json!({"path": "target.txt", "old_string": "beta", "new_string": "BETA"});
        let pv = build_tool_preview(&ws, "edit_file", &edit_args).unwrap();
        assert!(pv.warning.is_none(), "got: {:?}", pv.warning);
        assert_eq!(preview_removed_and_added(&pv.content), (vec!["beta"], vec!["BETA"]));
        assert_eq!(orig.replace("beta", "BETA"), "alpha\nBETA\ngamma\n");

        let hunks_args = json!({"path": "target.txt", "hunks": [
            {"old_string": "alpha", "new_string": "ALPHA"},
            {"old_string": "gamma", "new_string": "GAMMA"}
        ]});
        let pv = build_tool_preview(&ws, "apply_hunks", &hunks_args).unwrap();
        assert_eq!(
            preview_removed_and_added(&pv.content),
            (vec!["alpha", "gamma"], vec!["ALPHA", "GAMMA"])
        );

        let write_args = json!({"path": "target.txt", "content": "alpha\nBETA\nGAMMA\n"});
        let pv = build_tool_preview(&ws, "write_file", &write_args).unwrap();
        assert_eq!(preview_removed_and_added(&pv.content), (vec!["beta", "gamma"], vec!["BETA", "GAMMA"]));

        let pv = build_tool_preview(&ws, "delete_file", &json!({"path": "target.txt"})).unwrap();
        assert_eq!(
            preview_removed_and_added(&pv.content),
            (vec!["alpha", "beta", "gamma"], vec![])
        );
        assert!(pv.warning.as_deref().is_some_and(|w| w.contains("This file will be removed.")));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn unmatched_hunk_and_large_diff_produce_explicit_warnings() {
        let root = preview_fixture_ws("warn557");
        let ws = root.join("ws");
        fs::write(ws.join("h.txt"), "one\ntwo\n").unwrap();
        let pv = build_tool_preview(
            &ws,
            "apply_hunks",
            &json!({"path": "h.txt", "hunks": [
                {"old_string": "one", "new_string": "ONE"},
                {"old_string": "DOES_NOT_EXIST", "new_string": "X"}
            ]}),
        )
        .unwrap();
        assert_eq!(
            pv.warning.as_deref(),
            Some("Preview incomplete: 1 hunk(s) did not match target content.")
        );

        let big_old = (0..50).map(|i| format!("old-{i}")).collect::<Vec<_>>().join("\n");
        let big_new = (0..50).map(|i| format!("new-{i}")).collect::<Vec<_>>().join("\n");
        fs::write(ws.join("big.txt"), &big_old).unwrap();
        let pv = build_tool_preview(
            &ws,
            "write_file",
            &json!({"path": "big.txt", "content": big_new}),
        )
        .unwrap();
        assert!(pv.warning.as_deref().is_some_and(|w| w.contains(
            "Preview truncated: showing first 40 removed and 40 added lines (not a unified diff)."
        )));
        assert!(pv.content.ends_with('…'));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn ambiguous_hunk_preview_matches_execution_rejection() {
        let root = preview_fixture_ws("ambig573");
        let ws = root.join("ws");
        let text = "timeout = 30\nkeep\ntimeout = 30\n";
        fs::write(ws.join("cfg.txt"), text).unwrap();
        let hunks = vec![json!({"old_string": "timeout = 30", "new_string": "timeout = 60"})];
        let err = crate::agent::tool_preview::plan_hunks(text, &hunks).unwrap_err();
        assert!(err.contains("Ambiguous match"));
        let pv = build_tool_preview(
            &ws,
            "apply_hunks",
            &json!({"path": "cfg.txt", "hunks": hunks}),
        )
        .unwrap();
        assert!(!pv.trusted);
        assert_eq!(pv.content, PREVIEW_UNAVAILABLE);
        assert_eq!(pv.validation_error.as_deref(), Some(err.as_str()));
        assert!(!pv.content.contains("timeout = 60"));
        let _ = fs::remove_dir_all(&root);
    }
}
