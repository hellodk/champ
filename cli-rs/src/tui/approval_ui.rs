//! Approval modal rendering for the native TUI.

use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};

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
    let mut lines = Vec::new();
    lines.push(Line::from(vec![
        Span::styled(
            "Approval required",
            Style::default()
                .fg(if permission_profile == "read-only" {
                    ApprovalPalette::default().err
                } else {
                    ApprovalPalette::default().warn
                })
                .add_modifier(Modifier::BOLD),
        ),
    ]));
    lines.push(Line::from(format!("Tool: {}", req.tool_name)));
    lines.push(Line::from(vec![
        Span::styled("Policy: ", Style::default().fg(ApprovalPalette::default().muted)),
        Span::raw(format!(
            "{} · {}",
            permission_profile,
            truncate(&req.policy_reason, width.saturating_sub(12))
        )),
    ]));
    if let Some(ref pv) = req.preview {
        push_preview_lines(&mut lines, pv, width);
    } else {
        lines.push(Line::from(vec![
            Span::styled("Args: ", Style::default().fg(ApprovalPalette::default().muted)),
            Span::raw(truncate(&req.args_json, width.saturating_sub(8))),
        ]));
    }
    lines.push(Line::from(""));
    lines.push(Line::from(vec![Span::styled(
        "[y] allow once  [a] always (session)  [n/Esc] deny",
        Style::default().fg(ApprovalPalette::default().muted),
    )]));
    lines
}

fn push_preview_lines(out: &mut Vec<Line<'static>>, pv: &ToolPreview, width: usize) {
    if let Some(ref label) = pv.label {
        out.push(Line::from(vec![
            Span::styled(label.clone(), Style::default().add_modifier(Modifier::BOLD)),
        ]));
    }
    if let Some(ref paths) = pv.target_paths {
        if !paths.is_empty() {
            out.push(Line::from(format!("Target: {}", paths.join(", "))));
        }
    }
    if let Some(ref cwd) = pv.cwd {
        out.push(Line::from(format!("Working dir: {}", truncate(cwd, width))));
    }
    if let Some(ref iso) = pv.isolation {
        out.push(Line::from(vec![
            Span::styled("Isolation: ", Style::default().fg(ApprovalPalette::default().warn)),
            Span::raw(iso.clone()),
        ]));
    }
    if let Some(ref w) = pv.warning {
        out.push(Line::from(vec![
            Span::styled(format!("⚠ {w}"), Style::default().fg(ApprovalPalette::default().warn)),
        ]));
    }
    let p = ApprovalPalette::default();
    for line in pv.content.lines().take(36) {
        let style = if line.starts_with('+') {
            Style::default().fg(p.ok)
        } else if line.starts_with('-') {
            Style::default().fg(p.err)
        } else {
            Style::default().fg(p.text)
        };
        out.push(Line::from(vec![Span::styled(
            truncate(line, width),
            style,
        )]));
    }
}

impl Default for ApprovalPalette {
    fn default() -> Self {
        Self {
            text: Color::Rgb(243, 244, 246),
            muted: Color::Rgb(156, 163, 175),
            warn: Color::Rgb(251, 191, 36),
            err: Color::Rgb(248, 113, 113),
            ok: Color::Rgb(74, 222, 128),
        }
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