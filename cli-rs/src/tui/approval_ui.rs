//! Approval modal rendering for the native TUI.

use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};

use super::state::TuiTheme;
use super::theme::ThemeTokens;
use crate::agent::tool_preview::{ApprovalRequest, ToolPreview};

#[derive(Debug, Clone, Copy)]
pub struct ApprovalPalette {
    pub text: Color,
    pub muted: Color,
    pub accent: Color,
    pub warn: Color,
    pub err: Color,
    pub ok: Color,
    pub code_bg: Color,
    pub diff_add_bg: Color,
    pub diff_del_bg: Color,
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

fn approval_hint_line(permission_profile: &str, p: ApprovalPalette) -> Line<'static> {
    if permission_profile == "read-only" {
        Line::from(vec![
            Span::styled(
                "[n] / [Esc]",
                Style::default().fg(p.err).add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                " deny · read-only policy blocks approval",
                Style::default().fg(p.muted),
            ),
        ])
    } else {
        Line::from(vec![
            Span::styled(
                "[y]",
                Style::default().fg(p.ok).add_modifier(Modifier::BOLD),
            ),
            Span::styled(" allow once  ", Style::default().fg(p.muted)),
            Span::styled(
                "[a]",
                Style::default().fg(p.accent).add_modifier(Modifier::BOLD),
            ),
            Span::styled(" always (session)  ", Style::default().fg(p.muted)),
            Span::styled(
                "[n/Esc]",
                Style::default().fg(p.err).add_modifier(Modifier::BOLD),
            ),
            Span::styled(" deny", Style::default().fg(p.muted)),
        ])
    }
}

/// Detects high-risk shell/git command patterns so approval highlights them clearly.
pub fn detect_command_risk(command: &str) -> Option<&'static str> {
    let lower = command.to_ascii_lowercase();
    if lower.contains("rm -rf") || lower.contains("rm -fr") {
        Some("recursive forced delete (rm -rf)")
    } else if lower.contains("git push --force") || lower.contains("git push -f") {
        Some("force-push rewrites remote history")
    } else if lower.contains("git reset --hard") || lower.contains("git clean -fd") {
        Some("destructive git working-tree reset/clean")
    } else if lower.contains("mkfs") || lower.contains("dd if=") {
        Some("low-level disk write command")
    } else if lower.contains("drop table")
        || lower.contains("drop database")
        || lower.contains("truncate table")
    {
        Some("destructive database statement")
    } else if lower.contains("chmod -r") {
        Some("recursive permission change")
    } else if lower.starts_with("sudo ") || lower.contains(" sudo ") || lower.contains("&&sudo ") {
        Some("elevated privileges (sudo)")
    } else {
        None
    }
}

/// Splits a shell command into visual steps on unquoted newlines, `&&`, `||`, or `;`.
pub fn split_command_steps(command: &str) -> Vec<String> {
    let mut steps = Vec::new();
    let mut cur = String::new();
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    let chars: Vec<char> = command.chars().collect();
    let mut i = 0;

    let flush = |steps: &mut Vec<String>, cur: &mut String| {
        let trimmed = cur.trim();
        if !trimmed.is_empty() {
            steps.push(trimmed.to_string());
        }
        cur.clear();
    };

    while i < chars.len() {
        let ch = chars[i];
        if escaped {
            cur.push(ch);
            escaped = false;
            i += 1;
            continue;
        }
        if ch == '\\' && !in_single {
            cur.push(ch);
            escaped = true;
            i += 1;
            continue;
        }
        if ch == '\'' && !in_double {
            in_single = !in_single;
            cur.push(ch);
            i += 1;
            continue;
        }
        if ch == '"' && !in_single {
            in_double = !in_double;
            cur.push(ch);
            i += 1;
            continue;
        }
        if !in_single && !in_double {
            if ch == '\n' || ch == ';' {
                flush(&mut steps, &mut cur);
                i += 1;
                continue;
            }
            if (ch == '&' || ch == '|') && chars.get(i + 1) == Some(&ch) {
                flush(&mut steps, &mut cur);
                i += 2;
                continue;
            }
        }
        cur.push(ch);
        i += 1;
    }
    flush(&mut steps, &mut cur);
    steps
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
    lines.push(Line::from(vec![
        Span::styled("Tool: ", Style::default().fg(p.muted)),
        Span::styled(
            req.tool_name.clone(),
            Style::default().fg(p.accent).add_modifier(Modifier::BOLD),
        ),
    ]));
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
                Style::default()
                    .fg(p.accent)
                    .bg(p.code_bg)
                    .add_modifier(Modifier::BOLD),
            ),
        ]));
    }
    lines.push(Line::from(""));
    lines.push(approval_hint_line(permission_profile, p));
    lines
}

fn push_command_preview_lines(
    out: &mut Vec<Line<'static>>,
    pv: &ToolPreview,
    width: usize,
    p: ApprovalPalette,
) {
    let is_shell = pv.category.as_deref() == Some("shell");
    let risk = if is_shell || pv.category.as_deref() == Some("git_write") {
        detect_command_risk(&pv.content)
    } else {
        None
    };
    if let Some(reason) = risk {
        out.push(Line::from(Span::styled(
            format!("⚠ High-risk command: {reason}"),
            Style::default().fg(p.err).add_modifier(Modifier::BOLD),
        )));
    }
    let cmd_fg = if risk.is_some() { p.err } else { p.accent };
    let cmd_style = Style::default()
        .fg(cmd_fg)
        .bg(p.code_bg)
        .add_modifier(Modifier::BOLD);
    let prefix_style = Style::default()
        .fg(if risk.is_some() { p.err } else { p.muted })
        .bg(p.code_bg)
        .add_modifier(Modifier::BOLD);

    let steps = if is_shell {
        split_command_steps(&pv.content)
    } else {
        pv.content
            .lines()
            .map(str::to_string)
            .collect::<Vec<String>>()
    };
    let multi_step = is_shell && steps.len() > 1;
    for (idx, step) in steps.into_iter().take(36).enumerate() {
        let prefix = if is_shell {
            if multi_step {
                format!(" {}. $ ", idx + 1)
            } else {
                " $ ".to_string()
            }
        } else {
            " ".to_string()
        };
        let avail = width.saturating_sub(prefix.chars().count() + 1);
        out.push(Line::from(vec![
            Span::styled(prefix, prefix_style),
            Span::styled(format!("{} ", truncate(&step, avail)), cmd_style),
        ]));
    }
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
            out.push(Line::from(vec![
                Span::styled("Target: ", Style::default().fg(p.muted)),
                Span::styled(
                    paths.join(", "),
                    Style::default().fg(p.accent).add_modifier(Modifier::BOLD),
                ),
            ]));
        }
    }
    if let Some(ref cwd) = pv.cwd {
        out.push(Line::from(vec![
            Span::styled("Working dir: ", Style::default().fg(p.muted)),
            Span::styled(truncate(cwd, width), Style::default().fg(p.accent)),
        ]));
    }
    if let Some(ref iso) = pv.isolation {
        let is_sandboxed = iso.starts_with("sandbox") || iso.starts_with("os ");
        let iso_color = if is_sandboxed { p.ok } else { p.warn };
        out.push(Line::from(vec![
            Span::styled("Sandbox: ", Style::default().fg(p.muted)),
            Span::styled(
                iso.clone(),
                Style::default().fg(iso_color).add_modifier(Modifier::BOLD),
            ),
        ]));
    }
    if pv.preview_type == "command" {
        push_command_preview_lines(out, pv, width, p);
        return;
    }
    for line in pv.content.lines().take(36) {
        let style = if line.starts_with("+++") || line.starts_with("---") {
            Style::default().fg(p.text).add_modifier(Modifier::BOLD)
        } else if line.starts_with("@@") {
            Style::default().fg(p.accent).add_modifier(Modifier::BOLD)
        } else if line.starts_with('+') {
            Style::default().fg(p.ok).bg(p.diff_add_bg)
        } else if line.starts_with('-') {
            Style::default().fg(p.err).bg(p.diff_del_bg)
        } else {
            Style::default().fg(p.text)
        };
        out.push(Line::from(vec![Span::styled(truncate(line, width), style)]));
    }
}

impl ApprovalPalette {
    pub fn from_theme(theme: TuiTheme) -> Self {
        let tokens = ThemeTokens::for_theme(theme);
        Self {
            text: theme.fg(),
            muted: theme.muted(),
            accent: theme.accent(),
            warn: theme.warn(),
            err: theme.err(),
            ok: theme.ok(),
            code_bg: theme.elevated_bg(),
            diff_add_bg: tokens.diff_add_bg,
            diff_del_bg: tokens.diff_del_bg,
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
        let add_span = lines
            .iter()
            .flat_map(|l| l.spans.iter())
            .find(|s| s.content.contains("+new"))
            .unwrap();
        assert_eq!(add_span.style.fg, Some(ApprovalPalette::default().ok));
        assert_eq!(add_span.style.bg, Some(ApprovalPalette::default().diff_add_bg));
    }

    #[test]
    fn command_approval_highlights_steps_with_accent_and_code_bg() {
        let pv = ToolPreview::command("echo one && ls -la", Some("/tmp".into()), "shell");
        let req = ApprovalRequest::new("run_terminal_cmd", &json!({}), "", Some(pv));
        let palette = ApprovalPalette::default();
        let lines = approval_lines(&req, "supervised", 100);
        let step1 = lines
            .iter()
            .flat_map(|l| l.spans.iter())
            .find(|s| s.content.contains("echo one"))
            .expect("expected first command step");
        let step2 = lines
            .iter()
            .flat_map(|l| l.spans.iter())
            .find(|s| s.content.contains("ls -la"))
            .expect("expected second command step");
        assert_eq!(step1.style.fg, Some(palette.accent));
        assert_eq!(step1.style.bg, Some(palette.code_bg));
        assert_eq!(step2.style.fg, Some(palette.accent));
        assert_eq!(step2.style.bg, Some(palette.code_bg));
        let joined: String = lines
            .iter()
            .flat_map(|l| l.spans.iter().map(|s| s.content.as_ref()))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(joined.contains("1. $ "));
        assert!(joined.contains("2. $ "));
    }

    #[test]
    fn risky_command_approval_highlights_in_error_color_and_warns() {
        let pv = ToolPreview::command("rm -rf /tmp/old", Some("/tmp".into()), "shell");
        let req = ApprovalRequest::new("run_terminal_cmd", &json!({}), "", Some(pv));
        let palette = ApprovalPalette::default();
        let lines = approval_lines(&req, "supervised", 100);
        let cmd_span = lines
            .iter()
            .flat_map(|l| l.spans.iter())
            .find(|s| s.content.contains("rm -rf /tmp/old"))
            .expect("expected command span");
        assert_eq!(cmd_span.style.fg, Some(palette.err));
        let has_warning = lines
            .iter()
            .flat_map(|l| l.spans.iter())
            .any(|s| s.content.contains("High-risk command"));
        assert!(has_warning);
    }

    #[test]
    fn split_command_steps_respects_quotes() {
        let steps = split_command_steps("echo \"a && b\" && printf 'c; d'; pwd");
        assert_eq!(steps, vec!["echo \"a && b\"", "printf 'c; d'", "pwd"]);
    }

    #[test]
    fn sandbox_line_distinguishes_sandboxed_and_host_shell() {
        let palette = ApprovalPalette::default();

        let mut sandbox_pv = ToolPreview::command("ls", Some("/tmp".into()), "shell");
        sandbox_pv.isolation = Some("sandbox — active (bubblewrap, auto)".into());
        let sandbox_req = ApprovalRequest::new("run_terminal_cmd", &json!({}), "", Some(sandbox_pv));
        let sandbox_lines = approval_lines(&sandbox_req, "supervised", 100);
        let sandbox_span = sandbox_lines
            .iter()
            .flat_map(|l| l.spans.iter())
            .find(|s| s.content.starts_with("sandbox"))
            .unwrap();
        assert_eq!(sandbox_span.style.fg, Some(palette.ok));

        let mut host_pv = ToolPreview::command("ls", Some("/tmp".into()), "shell");
        host_pv.isolation = Some("host shell (sandbox off)".into());
        let host_req = ApprovalRequest::new("run_terminal_cmd", &json!({}), "", Some(host_pv));
        let host_lines = approval_lines(&host_req, "supervised", 100);
        let host_span = host_lines
            .iter()
            .flat_map(|l| l.spans.iter())
            .find(|s| s.content.starts_with("host shell"))
            .unwrap();
        assert_eq!(host_span.style.fg, Some(palette.warn));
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
