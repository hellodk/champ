//! Informational and diagnostic overlay modals.

use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::widgets::{Block, Borders, Clear, List, ListItem, ListState, Paragraph, Wrap};
use ratatui::Frame;

use super::super::render::{context_rail_lines, expand_tabs_for_tui};
use super::super::state::{job_rows, TuiState, TuiTheme};
use super::{centered_rect, modal_surface_style, record_list_rows, wrap_plain_text_to_width};

pub(super) fn draw_integrations(
    f: &mut Frame,
    state: &TuiState,
    t: TuiTheme,
    compact: bool,
    area: Rect,
) {
    let popup = centered_rect(if compact { 90 } else { 72 }, 55, area);
    f.render_widget(Clear, popup);
    let mut lines = vec![format!("MCP Servers: {}", state.mcp_summary)];
    if state.mcp_details.is_empty() {
        lines.push("  (no MCP servers configured)".into());
    } else {
        for row in &state.mcp_details {
            lines.push(format!("  • {row}"));
        }
    }
    lines.push(String::new());
    lines.push(format!("LSP Servers: {}", state.lsp_summary));
    if state.lsp_details.is_empty() {
        lines.push("  (no LSP servers configured)".into());
    } else {
        for row in &state.lsp_details {
            lines.push(format!("  • {row}"));
        }
    }
    lines.push(String::new());
    if state.show_technical_details {
        lines.push(format!("Route: {}", state.route_label));
        lines.push(format!("Workspace: {}", state.workspace_label));
        lines.push("Press d for summary, Esc to close.".into());
    } else {
        lines.push(format!("Workspace: {}", state.workspace_label));
        lines.push("Press d for details, Esc to close.".into());
    }
    let p = Paragraph::new(lines.join("\n"))
        .style(modal_surface_style(t))
        .scroll((state.modal_scroll.min(u16::MAX as usize) as u16, 0))
        .wrap(Wrap { trim: false })
        .block(
            Block::default()
                .title(" Integrations (MCP / LSP) ")
                .borders(Borders::ALL)
                .border_style(Style::default().fg(t.accent()))
                .style(modal_surface_style(t)),
        );
    f.render_widget(p, popup);
}

pub(super) fn draw_plan(f: &mut Frame, state: &TuiState, t: TuiTheme, compact: bool, area: Rect) {
    let popup = centered_rect(if compact { 92 } else { 70 }, 55, area);
    f.render_widget(Clear, popup);
    let items: Vec<ListItem> = if state.plan_items.is_empty() {
        vec![ListItem::new(
            "  No plan items recorded yet (todo_write updates appear here).",
        )]
    } else {
        let start = state
            .modal_scroll
            .min(state.plan_items.len().saturating_sub(1));
        state.plan_items[start..]
            .iter()
            .map(|item| {
                let mark = match item.status.as_str() {
                    "completed" => "[✓]",
                    "in_progress" => "[▶]",
                    _ => "[ ]",
                };
                ListItem::new(format!("  {mark} {}", item.content))
            })
            .collect()
    };
    let list = List::new(items).style(modal_surface_style(t)).block(
        Block::default()
            .title(" Active Plan (Esc=Close) ")
            .borders(Borders::ALL)
            .border_style(Style::default().fg(t.accent()))
            .style(modal_surface_style(t)),
    );
    f.render_widget(list, popup);
}

pub(super) fn draw_details(
    f: &mut Frame,
    state: &TuiState,
    t: TuiTheme,
    compact: bool,
    area: Rect,
) {
    let popup = centered_rect(if compact { 92 } else { 70 }, 65, area);
    f.render_widget(Clear, popup);
    let p = Paragraph::new(context_rail_lines(state))
        .style(modal_surface_style(t))
        .scroll((state.modal_scroll.min(u16::MAX as usize) as u16, 0))
        .wrap(Wrap { trim: false })
        .block(
            Block::default()
                .title(" Workspace Context Details (Esc=Close) ")
                .borders(Borders::ALL)
                .border_style(Style::default().fg(t.accent()))
                .style(modal_surface_style(t)),
        );
    f.render_widget(p, popup);
}

pub(super) fn draw_jobs(
    f: &mut Frame,
    state: &mut TuiState,
    t: TuiTheme,
    compact: bool,
    area: Rect,
    cursor: usize,
) {
    let popup = centered_rect(if compact { 92 } else { 70 }, 55, area);
    f.render_widget(Clear, popup);
    let rows = job_rows(&state.workspace);
    let (items, selected): (Vec<ListItem>, Option<usize>) = if rows.is_empty() {
        (
            vec![ListItem::new("  No background jobs (.champ/jobs).")],
            None,
        )
    } else {
        let sel = cursor.min(rows.len().saturating_sub(1));
        let list_items = rows.into_iter().map(ListItem::new).collect();
        (list_items, Some(sel))
    };
    let list = List::new(items)
        .style(modal_surface_style(t))
        .highlight_symbol("▶ ")
        .highlight_style(
            Style::default()
                .fg(super::super::theme::ThemeTokens::for_theme(t).accent)
                .bg(super::super::theme::ThemeTokens::for_theme(t).selected_bg)
                .add_modifier(Modifier::BOLD),
        )
        .block(
            Block::default()
                .title(" Background jobs (x=Kill, Esc=Close) ")
                .borders(Borders::ALL)
                .border_style(Style::default().fg(t.accent()))
                .style(modal_surface_style(t)),
        );
    let mut list_state = ListState::default().with_selected(selected);
    let job_count = job_rows(&state.workspace).len();
    let inner = Rect::new(
        popup.x.saturating_add(1),
        popup.y.saturating_add(1),
        popup.width.saturating_sub(2),
        popup.height.saturating_sub(2),
    );
    f.render_stateful_widget(list, popup, &mut list_state);
    let job_offset = list_state.offset();
    if job_count > 0 {
        record_list_rows(state, inner, job_count, job_offset);
    }
}

pub(super) fn draw_doctor(f: &mut Frame, state: &TuiState, t: TuiTheme, compact: bool, area: Rect) {
    let popup = centered_rect(if compact { 92 } else { 75 }, 65, area);
    f.render_widget(Clear, popup);
    let raw_body = if state.doctor_report.is_empty() {
        "Press F12 to refresh doctor report.".into()
    } else {
        expand_tabs_for_tui(&state.doctor_report)
    };
    let inner_w = popup.width.saturating_sub(2) as usize;
    let body = wrap_plain_text_to_width(&raw_body, inner_w);
    let p = Paragraph::new(body)
        .style(modal_surface_style(t))
        .scroll((state.modal_scroll.min(u16::MAX as usize) as u16, 0))
        .block(
            Block::default()
                .title(" Champ Doctor (F12=Refresh, Esc=Close) ")
                .borders(Borders::ALL)
                .border_type(ratatui::widgets::BorderType::Rounded)
                .border_style(Style::default().fg(t.ok()))
                .style(modal_surface_style(t)),
        );
    f.render_widget(p, popup);
}

pub(super) fn draw_audit(f: &mut Frame, state: &TuiState, t: TuiTheme, compact: bool, area: Rect) {
    let popup = centered_rect(if compact { 92 } else { 75 }, 60, area);
    f.render_widget(Clear, popup);
    let status = crate::audit_log::hash_chain_status(&state.workspace);
    let events = crate::audit_log::tail_events(&state.workspace, 20);
    let body = if events.is_empty() {
        format!("No audit events yet.\nIntegrity: {status}\n")
    } else {
        let mut lines = vec![format!("Integrity: {status}")];
        for e in events {
            lines.push(format!(
                "{}  {}  {}  {}  {}",
                e.at,
                e.tool,
                e.policy,
                e.outcome,
                e.detail.as_deref().unwrap_or("")
            ));
        }
        lines.join("\n")
    };
    let p = Paragraph::new(expand_tabs_for_tui(&body))
        .style(modal_surface_style(t))
        .scroll((state.modal_scroll.min(u16::MAX as usize) as u16, 0))
        .wrap(Wrap { trim: false })
        .block(
            Block::default()
                .title(" Audit tail (F9, Esc=Close) ")
                .borders(Borders::ALL)
                .border_style(Style::default().fg(t.warn()))
                .style(modal_surface_style(t)),
        );
    f.render_widget(p, popup);
}

pub(super) fn draw_logs(f: &mut Frame, state: &TuiState, t: TuiTheme, compact: bool, area: Rect) {
    let popup = centered_rect(if compact { 92 } else { 78 }, 62, area);
    f.render_widget(Clear, popup);
    let path = crate::diag_log::default_log_path();
    let lines = crate::diag_log::tail_lines(120);
    let body = if lines.is_empty() {
        format!(
            "No diagnostic log entries yet.\nLog file: {}\nSet CHAMP_LOG_LEVEL=debug for verbose output.",
            path.display()
        )
    } else {
        let start = state.logs_scroll.min(lines.len().saturating_sub(1));
        let scrubbed = crate::security::scrub_secrets_unbounded(&lines[start..].join("\n"));
        format!("{}\n\n{scrubbed}", path.display())
    };
    let p = Paragraph::new(expand_tabs_for_tui(&body))
        .style(modal_surface_style(t))
        .wrap(Wrap { trim: false })
        .block(
            Block::default()
                .title(" Diagnostic Logs (/logs, ↑/↓ Scroll, y/c=Copy, Esc=Close) ")
                .borders(Borders::ALL)
                .border_style(Style::default().fg(t.accent()))
                .style(modal_surface_style(t)),
        );
    f.render_widget(p, popup);
}

pub(super) fn draw_policy(f: &mut Frame, state: &TuiState, t: TuiTheme, compact: bool, area: Rect) {
    let popup = centered_rect(if compact { 92 } else { 70 }, 55, area);
    f.render_widget(Clear, popup);
    let (code, text, _) = crate::policy_cmd::run_policy(&state.workspace, false);
    let warn_block = match crate::policy_cmd::load_policy_layers_struct(&state.workspace, None) {
        Ok(layers) if !layers.warnings.is_empty() => {
            format!(
                "Warnings ({}):\n  - {}\n\n",
                layers.warnings.len(),
                layers.warnings.join("\n  - ")
            )
        }
        Err(e) => format!("Policy error:\n  {e}\n\n"),
        Ok(_) => String::new(),
    };
    let body = format!(
        "Active permission profile: {}\nPolicy file: {}\n\n{}{}\n(exit code {})\n",
        state.mode_label, state.policy_path, warn_block, text, code
    );
    let p = Paragraph::new(expand_tabs_for_tui(&body))
        .style(modal_surface_style(t))
        .scroll((state.modal_scroll.min(u16::MAX as usize) as u16, 0))
        .wrap(Wrap { trim: false })
        .block(
            Block::default()
                .title(" Policy snapshot (F10, Esc=Close) ")
                .borders(Borders::ALL)
                .border_style(Style::default().fg(t.warn()))
                .style(modal_surface_style(t)),
        );
    f.render_widget(p, popup);
}

pub(super) fn draw_routing_explain(
    f: &mut Frame,
    state: &TuiState,
    t: TuiTheme,
    compact: bool,
    area: Rect,
) {
    let popup = centered_rect(if compact { 92 } else { 70 }, 45, area);
    f.render_widget(Clear, popup);
    let body = crate::routing_state::explain_text();
    let p = Paragraph::new(expand_tabs_for_tui(&body))
        .style(modal_surface_style(t))
        .scroll((state.modal_scroll.min(u16::MAX as usize) as u16, 0))
        .wrap(Wrap { trim: false })
        .block(
            Block::default()
                .title(" Routing explain (F8, Esc=Close) ")
                .borders(Borders::ALL)
                .border_style(Style::default().fg(t.accent()))
                .style(modal_surface_style(t)),
        );
    f.render_widget(p, popup);
}
