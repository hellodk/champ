//! Approval modal rendering for the native TUI.

use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};

use super::state::TuiTheme;
use crate::agent::tool_preview::{ApprovalRequest, ToolPreview};

#[derive(Debug, Clone, Copy)]
pub struct ApprovalPalette {
    pub text: Color,
    pub muted: Color,
    pub warn: Color,
    pub err: Color,
    pub ok: Color,
}

pub fn approval_lines(
    req: &ApprovalRequest,
    permission_profile: &str,
    width: usize,
) -> Vec<Line<'static>> {
    approval_lines_themed(req, permission_profile, width, ApprovalPalette::default())
}

pub fn approval_lines_for_theme(
    req: &ApprovalRequest,
    permission_profile: &str,
    width: usize,
    theme: TuiTheme,
) -> Vec<Line<'static>> {
    approval_lines_themed(
        req,
        permission_profile,
        width,
        ApprovalPalette::from_theme(theme),
    )
}

/// Ink `approvalPolicySummary` parity (`src/tui/chrome.ts`).
pub fn approval_policy_summary(permission_profile: &str) -> &'static str {
    match permission_profile {
        "read-only" => "read-only policy denies state-changing actions",
        "autonomous" => "autonomous policy — explicit approval requested",
        _ => "supervised policy requires confirmation",
    }
}

fn approval_hint(permission_profile: &str) -> &'static str {
    if permission_profile == "read-only" {
        "[n] / [Esc] deny · read-only policy blocks approval"
    } else {
        "[y] allow once  [a] always (session)  [n/Esc] deny"
    }
}

fn approval_lines_themed(
    req: &ApprovalRequest,
    permission_profile: &str,
    width: usize,
    p: ApprovalPalette,
) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    lines.push(Line::from(vec![Span::styled(
        "Approval required",
        Style::default()
            .fg(if permission_profile == "read-only" {
                p.err
            } else {
                p.warn
            })
            .add_modifier(Modifier::BOLD),
    )]));
    lines.push(Line::from(Span::styled(
        format!("Tool: {}", req.tool_name),
        Style::default().fg(p.text),
    )));
    let policy_detail = if req.policy_reason.trim().is_empty() {
        approval_policy_summary(permission_profile).to_string()
    } else {
        req.policy_reason.clone()
    };
    lines.push(Line::from(vec![
        Span::styled("Policy: ", Style::default().fg(p.muted)),
        Span::styled(
            truncate(&policy_detail, width.saturating_sub(8)),
            Style::default().fg(if permission_profile == "read-only" {
                p.err
            } else {
                p.text
            }),
        ),
    ]));
    if let Some(ref pv) = req.preview {
        push_preview_lines(&mut lines, pv, width, p);
    } else {
        lines.push(Line::from(vec![
            Span::styled("Args: ", Style::default().fg(p.muted)),
            Span::styled(
                truncate(&req.args_json, width.saturating_sub(8)),
                Style::default().fg(p.text),
            ),
        ]));
    }
    lines.push(Line::from(""));
    lines.push(Line::from(vec![Span::styled(
        approval_hint(permission_profile),
        Style::default().fg(p.muted),
    )]));
    lines
}

fn push_preview_lines(
    out: &mut Vec<Line<'static>>,
    pv: &ToolPreview,
    width: usize,
    p: ApprovalPalette,
) {
    if let Some(ref label) = pv.label {
        out.push(Line::from(vec![Span::styled(
            label.clone(),
            Style::default().fg(p.text).add_modifier(Modifier::BOLD),
        )]));
    }
    if let Some(ref w) = pv.warning {
        out.push(Line::from(vec![Span::styled(
            format!("⚠ {w}"),
            Style::default().fg(p.warn).add_modifier(Modifier::BOLD),
        )]));
    }
    if let Some(ref paths) = pv.target_paths {
        if !paths.is_empty() {
            out.push(Line::from(Span::styled(
                format!("Target: {}", paths.join(", ")),
                Style::default().fg(p.muted),
            )));
        }
    }
    if let Some(ref cwd) = pv.cwd {
        out.push(Line::from(Span::styled(
            format!("Working dir: {}", truncate(cwd, width)),
            Style::default().fg(p.muted),
        )));
    }
    if let Some(ref iso) = pv.isolation {
        out.push(Line::from(vec![
            Span::styled("Isolation: ", Style::default().fg(p.warn)),
            Span::styled(iso.clone(), Style::default().fg(p.text)),
        ]));
    }
    for line in pv.content.lines().take(36) {
        let style = if line.starts_with('+') {
            Style::default().fg(p.ok)
        } else if line.starts_with('-') {
            Style::default().fg(p.err)
        } else {
            Style::default().fg(p.text)
        };
        out.push(Line::from(vec![Span::styled(truncate(line, width), style)]));
    }
}

impl ApprovalPalette {
    pub fn from_theme(theme: TuiTheme) -> Self {
        Self {
            text: theme.fg(),
            muted: theme.muted(),
            warn: theme.warn(),
            err: theme.err(),
            ok: theme.ok(),
        }
    }
}

impl Default for ApprovalPalette {
    fn default() -> Self {
        Self::from_theme(TuiTheme::Dark)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::tool_preview::{ApprovalRequest, ToolPreview};
    use serde_json::json;

    #[test]
    fn approval_fixture_preview_renders_diff_and_warning() {
        let mut preview =
            ToolPreview::diff("-old\n+new\n ctx", "README.md", vec!["README.md".into()]);
        preview.warning = Some("overwrites existing file".into());
        let req = ApprovalRequest::new(
            "write_file",
            &json!({}),
            "supervised policy requires confirmation",
            Some(preview),
        );
        let lines = approval_lines(&req, "supervised", 100);
        let text: String = lines
            .iter()
            .flat_map(|l| l.spans.iter().map(|s| s.content.clone()))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains("write_file"));
        assert!(text.contains("+new"));
        assert!(text.contains("overwrites existing file"));
        assert!(text.contains("README.md"));
    }

    #[test]
    fn read_only_approval_uses_policy_summary_and_deny_hint() {
        let req = ApprovalRequest::new("write_file", &json!({}), "", None);
        let lines = approval_lines(&req, "read-only", 100);
        let text: String = lines
            .iter()
            .flat_map(|l| l.spans.iter().map(|s| s.content.clone()))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains("read-only policy denies"));
        assert!(text.contains("read-only policy blocks approval"));
        assert!(!text.contains("[y] allow once"));
    }
}

fn truncate(s: &str, max: usize) -> String {
    if max == 0 {
        return String::new();
    }
    let chars: String = s.chars().take(max).collect();
    if chars.chars().count() < s.chars().count() {
        format!("{chars}…")
    } else {
        chars
    }
}
