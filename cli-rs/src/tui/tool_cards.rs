//! Tool activity card models for the native TUI.

use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolFamily {
    File,
    Search,
    Shell,
    Test,
    Git,
    Delegate,
    Mcp,
    Web,
    Lsp,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolCardStatus {
    Running,
    Succeeded,
    Failed,
    Interrupted,
}

#[derive(Debug, Clone)]
pub struct ToolRecord {
    pub id: u64,
    pub name: String,
    pub args_summary: String,
    pub target: Option<String>,
    pub family: ToolFamily,
    pub status: ToolCardStatus,
    pub started: Instant,
    pub duration: Option<Duration>,
    pub output_tail: String,
}

#[derive(Debug, Clone)]
pub struct ToolCardModel {
    pub family: ToolFamily,
    pub title: String,
    pub summary: String,
    pub status: ToolCardStatus,
    pub duration_label: Option<String>,
}

pub fn tool_family(name: &str) -> ToolFamily {
    let n = name.to_ascii_lowercase();
    match n.as_str() {
        "read_file" | "write_file" | "create_file" | "delete_file" | "edit_file"
        | "apply_hunks" | "list_directory" => ToolFamily::File,
        "grep_search" | "file_search" | "codebase_search" | "search_docs" => ToolFamily::Search,
        "run_terminal_cmd" => ToolFamily::Shell,
        "run_tests" => ToolFamily::Test,
        "git_status" | "git_diff" | "git_log" | "git" => ToolFamily::Git,
        "delegate_task" => ToolFamily::Delegate,
        "web_search" | "fetch_url" | "browser" => ToolFamily::Web,
        _ if n.starts_with("mcp_") => ToolFamily::Mcp,
        _ if n.starts_with("lsp_") || n == "wait_for_diagnostics" => ToolFamily::Lsp,
        _ => ToolFamily::Other,
    }
}

pub fn family_label(f: ToolFamily) -> &'static str {
    match f {
        ToolFamily::File => "FILE",
        ToolFamily::Search => "SEARCH",
        ToolFamily::Shell => "SHELL",
        ToolFamily::Test => "TEST",
        ToolFamily::Git => "GIT",
        ToolFamily::Delegate => "DELEGATE",
        ToolFamily::Mcp => "MCP",
        ToolFamily::Web => "WEB",
        ToolFamily::Lsp => "LSP",
        ToolFamily::Other => "TOOL",
    }
}

pub fn extract_target(name: &str, args_json: &str) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(args_json).ok()?;
    let key_list: &[&str] = match tool_family(name) {
        ToolFamily::File => &["path", "directory", "file"],
        ToolFamily::Search => &["query", "pattern", "path"],
        ToolFamily::Shell => &["command"],
        _ => &["path", "query", "command", "target"],
    };
    for k in key_list {
        if let Some(s) = v.get(k).and_then(|x| x.as_str()) {
            if !s.is_empty() {
                return Some(s.to_string());
            }
        }
    }
    None
}

impl ToolRecord {
    pub fn start(id: u64, name: impl Into<String>, args_summary: impl Into<String>) -> Self {
        let name = name.into();
        let args_summary = args_summary.into();
        let target = extract_target(&name, &args_summary);
        let family = tool_family(&name);
        Self {
            id,
            name,
            args_summary,
            target,
            family,
            status: ToolCardStatus::Running,
            started: Instant::now(),
            duration: None,
            output_tail: String::new(),
        }
    }

    pub fn finish(&mut self, ok: bool, output: &str) {
        self.duration = Some(self.started.elapsed());
        let interrupted = !ok && output.to_ascii_lowercase().contains("abort");
        self.status = if interrupted {
            ToolCardStatus::Interrupted
        } else if ok {
            ToolCardStatus::Succeeded
        } else {
            ToolCardStatus::Failed
        };
        self.output_tail = output
            .lines()
            .take(6)
            .collect::<Vec<_>>()
            .join(" | ");
        if self.output_tail.chars().count() > 280 {
            self.output_tail = self
                .output_tail
                .chars()
                .take(280)
                .collect::<String>()
                + "…";
        }
    }

    pub fn to_card(&self) -> ToolCardModel {
        let duration_label = self
            .duration
            .map(|d| format!("{:.1}s", d.as_secs_f32()));
        let summary = if self.output_tail.is_empty() {
            self.target.clone().unwrap_or_else(|| self.args_summary.clone())
        } else {
            self.output_tail.clone()
        };
        ToolCardModel {
            family: self.family,
            title: self.name.clone(),
            summary,
            status: self.status,
            duration_label,
        }
    }
}

pub fn card_one_line(card: &ToolCardModel) -> String {
    let mark = match card.status {
        ToolCardStatus::Running => "…",
        ToolCardStatus::Succeeded => "✓",
        ToolCardStatus::Failed => "✗",
        ToolCardStatus::Interrupted => "⏹",
    };
    let dur = card
        .duration_label
        .as_deref()
        .map(|d| format!(" · {d}"))
        .unwrap_or_default();
    format!(
        "▸ {} · {} · {}{} · {}",
        family_label(card.family),
        card.title,
        mark,
        dur,
        card.summary
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn card_family_and_target() {
        let mut rec = ToolRecord::start(1, "edit_file", r#"{"path":"src/lib.rs"}"#);
        assert_eq!(rec.family, ToolFamily::File);
        assert_eq!(rec.target.as_deref(), Some("src/lib.rs"));
        rec.finish(true, "edited\n");
        let line = card_one_line(&rec.to_card());
        assert!(line.contains("FILE"));
        assert!(line.contains("edit_file"));
    }
}