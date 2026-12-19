//! Ratatui rendering for main layout, context rail, autocomplete, and overlay modals.

use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, List, ListItem, Paragraph, Wrap};
use ratatui::Frame;

use super::approval_ui;
use super::state::{job_rows, truncate_chars, OverlayModal, TranscriptKind, TuiState};
use super::tool_cards::card_one_line;

pub fn context_rail_lines<'a>(state: &TuiState) -> Vec<Line<'a>> {
    let t = state.theme;
    let pct = if state.context_window > 0 {
        ((state.tokens_est * 100) / state.context_window).min(100)
    } else {
        0
    };
    let mut lines = vec![
        Line::from(vec![
            Span::styled("Workspace: ", Style::default().fg(t.muted())),
            Span::styled(
                state.workspace_label.clone(),
                Style::default().fg(t.fg()).add_modifier(Modifier::BOLD),
            ),
        ]),
        Line::from(vec![
            Span::styled("Model: ", Style::default().fg(t.muted())),
            Span::styled(
                truncate_chars(&format!("{} · {}", state.provider_label, state.model_label), 24),
                Style::default().fg(t.accent()),
            ),
        ]),
        Line::from(vec![
            Span::styled("Mode: ", Style::default().fg(t.muted())),
            Span::styled(state.mode_label.clone(), Style::default().fg(t.warn())),
        ]),
        Line::from(vec![
            Span::styled("Context: ", Style::default().fg(t.muted())),
            Span::styled(format!("{pct}% ({}t)", state.tokens_est), Style::default().fg(t.fg())),
        ]),
        Line::from(vec![
            Span::styled("MCP: ", Style::default().fg(t.muted())),
            Span::styled(state.mcp_summary.clone(), Style::default().fg(t.fg())),
        ]),
        Line::from(vec![
            Span::styled("LSP: ", Style::default().fg(t.muted())),
            Span::styled(state.lsp_summary.clone(), Style::default().fg(t.fg())),
        ]),
        Line::from(vec![
            Span::styled("Route: ", Style::default().fg(t.muted())),
            Span::styled(
                truncate_chars(&state.route_label, 28),
                Style::default().fg(t.accent()),
            ),
        ]),
        Line::from(vec![
            Span::styled("Index: ", Style::default().fg(t.muted())),
            Span::styled(state.index_label.clone(), Style::default().fg(t.fg())),
        ]),
        Line::from(""),
        Line::from(Span::styled(
            "Plan",
            Style::default().fg(t.accent()).add_modifier(Modifier::BOLD),
        )),
    ];
    if state.plan_items.is_empty() {
        lines.push(Line::from(Span::styled(
            "  (no active plan)",
            Style::default().fg(t.muted()),
        )));
    } else {
        for item in state.plan_items.iter().take(6) {
            let icon = match item.status.as_str() {
                "completed" => "✓",
                "in_progress" => "▶",
                _ => "○",
            };
            lines.push(Line::from(Span::styled(
                format!(" {icon} {}", truncate_chars(&item.content, 28)),
                Style::default().fg(t.fg()),
            )));
        }
    }
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        "Changed Files",
        Style::default().fg(t.accent()).add_modifier(Modifier::BOLD),
    )));
    if state.changed_files.is_empty() {
        lines.push(Line::from(Span::styled(
            "  (none recorded)",
            Style::default().fg(t.muted()),
        )));
    } else {
        for f in state.changed_files.iter().take(6) {
            lines.push(Line::from(Span::styled(
                format!(" • {}", truncate_chars(f, 28)),
                Style::default().fg(t.fg()),
            )));
        }
    }
    lines
}

pub fn draw_ui(f: &mut Frame, state: &TuiState) {
    let t = state.theme;
    let area = f.area();
    f.render_widget(Block::default().style(Style::default().bg(t.bg()).fg(t.fg())), area);

    let compact = area.width < 80;
    let wide = area.width >= 100;

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3),
            Constraint::Min(4),
            Constraint::Length(1),
            Constraint::Length(3),
        ])
        .split(area);

    let ctx_pct = if state.context_window > 0 {
        ((state.tokens_est * 100) / state.context_window).min(100)
    } else {
        0
    };
    let max_model_chars = if compact { 16 } else { 32 };
    let header_line = if compact {
        Line::from(vec![
            Span::styled(
                " CHAMP ",
                Style::default()
                    .fg(Color::Black)
                    .bg(t.accent())
                    .add_modifier(Modifier::BOLD),
            ),
            Span::raw(" "),
            Span::styled(
                truncate_chars(&state.model_label, max_model_chars),
                Style::default().fg(t.accent()),
            ),
            Span::styled(
                format!(" | {} | {}%", state.mode_label, ctx_pct),
                Style::default().fg(t.muted()),
            ),
        ])
    } else {
        Line::from(vec![
            Span::styled(
                " CHAMP ",
                Style::default()
                    .fg(Color::Black)
                    .bg(t.accent())
                    .add_modifier(Modifier::BOLD),
            ),
            Span::raw(" "),
            Span::styled(
                format!("{} ", truncate_chars(&state.workspace_label, 20)),
                Style::default().fg(t.fg()).add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!(
                    "| {}/{} ",
                    state.provider_label,
                    truncate_chars(&state.model_label, max_model_chars)
                ),
                Style::default().fg(t.accent()),
            ),
            Span::styled(
                format!("| mode:{} ", state.mode_label),
                Style::default().fg(t.warn()),
            ),
            Span::styled(
                format!("| ctx:{}% ", ctx_pct),
                Style::default().fg(t.muted()),
            ),
            Span::styled(
                format!("| mcp:{}", state.mcp_summary),
                Style::default().fg(t.muted()),
            ),
        ])
    };
    let header = Paragraph::new(header_line).block(
        Block::default()
            .borders(Borders::ALL)
            .border_style(Style::default().fg(t.muted())),
    );
    f.render_widget(header, chunks[0]);

    let (chat_area, rail_area) = if wide {
        let cols = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Min(72), Constraint::Length(36)])
            .split(chunks[1]);
        (cols[0], Some(cols[1]))
    } else {
        (chunks[1], None)
    };

    let mut lines: Vec<Line> = Vec::new();
    for item in &state.transcript {
        let (prefix, color) = match item.kind {
            TranscriptKind::User => ("You: ", t.accent()),
            TranscriptKind::Assistant => ("Champ: ", t.ok()),
            TranscriptKind::Tool => ("  ", t.muted()),
            TranscriptKind::System => ("[sys] ", t.warn()),
            TranscriptKind::Error => ("[err] ", t.err()),
        };
        for (i, l) in item.text.lines().enumerate() {
            if i == 0 {
                lines.push(Line::from(vec![
                    Span::styled(prefix, Style::default().fg(color).add_modifier(Modifier::BOLD)),
                    Span::styled(l.to_string(), Style::default().fg(t.fg())),
                ]));
            } else {
                lines.push(Line::from(Span::styled(
                    format!("  {l}"),
                    Style::default().fg(t.fg()),
                )));
            }
        }
        lines.push(Line::from(""));
    }
    if !state.reasoning_buf.is_empty() && state.busy {
        lines.push(Line::from(vec![
            Span::styled("[thinking] ", Style::default().fg(t.muted())),
            Span::styled(
                truncate_chars(&state.reasoning_buf, 120),
                Style::default().fg(t.muted()),
            ),
        ]));
    }
    if !state.streaming_buf.is_empty() {
        for (i, l) in state.streaming_buf.lines().enumerate() {
            if i == 0 {
                lines.push(Line::from(vec![
                    Span::styled(
                        "Champ: ",
                        Style::default().fg(t.ok()).add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(l.to_string(), Style::default().fg(t.fg())),
                ]));
            } else {
                lines.push(Line::from(Span::styled(
                    format!("  {l}"),
                    Style::default().fg(t.fg()),
                )));
            }
        }
    }

    let inner_h = chat_area.height.saturating_sub(2) as usize;
    let total_lines = lines.len();
    let max_scroll = total_lines.saturating_sub(inner_h) as u16;
    let scroll_top = max_scroll.saturating_sub(state.scroll_from_bottom.min(max_scroll));
    let transcript = Paragraph::new(lines)
        .wrap(Wrap { trim: false })
        .scroll((scroll_top, 0))
        .block(
            Block::default()
                .title(if compact {
                    " Chat "
                } else {
                    " Transcript (PgUp/PgDn scroll) "
                })
                .borders(Borders::ALL)
                .border_style(Style::default().fg(t.muted())),
        );
    f.render_widget(transcript, chat_area);

    if let Some(ra) = rail_area {
        let rail = Paragraph::new(context_rail_lines(state))
            .wrap(Wrap { trim: false })
            .block(
                Block::default()
                    .title(" Workspace Context ")
                    .borders(Borders::ALL)
                    .border_style(Style::default().fg(t.accent())),
            );
        f.render_widget(rail, ra);
    }

    let spinner = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧"];
    let status_text = if state.busy {
        if compact {
            format!(" {} Running… (Ctrl+C abort)", spinner[state.tick % spinner.len()])
        } else {
            format!(
                " {} Running… (Ctrl+C abort) | F2 Models  F3 Settings  F5 Plan  Ctrl+G Details  Ctrl+E Tools",
                spinner[state.tick % spinner.len()]
            )
        }
    } else if compact {
        format!(
            " Ready | ●{} | F6 Sess F7 Jobs | /help",
            state.doctor_dot.chars().next().unwrap_or('?')
        )
    } else {
        format!(
            " Ready | doctor:{} | F1 Setup F6 Sessions F7 Jobs F8 Route F9 Audit F10 Policy F12 Doctor | Ctrl+E tools",
            state.doctor_dot
        )
    };
    f.render_widget(
        Paragraph::new(status_text).style(Style::default().fg(t.muted())),
        chunks[2],
    );

    let input = Paragraph::new(state.input.as_str()).block(
        Block::default()
            .title(" Prompt (/ commands, @ files) ")
            .borders(Borders::ALL)
            .border_style(Style::default().fg(t.accent())),
    );
    f.render_widget(input, chunks[3]);
    let cursor_col = chunks[3]
        .x
        .saturating_add(1 + state.input[..state.cursor_pos].chars().count() as u16)
        .min(chunks[3].x.saturating_add(chunks[3].width.saturating_sub(2)));
    f.set_cursor_position((cursor_col, chunks[3].y + 1));

    let ac_items = state.active_autocomplete();
    if !ac_items.is_empty() && area.height >= 12 {
        let h = (ac_items.len() as u16 + 2).min(chunks[1].height.max(4));
        let popup = Rect::new(
            chunks[3].x,
            chunks[3].y.saturating_sub(h),
            chunks[3].width.min(72),
            h,
        );
        f.render_widget(Clear, popup);
        let list_items: Vec<ListItem> = ac_items
            .iter()
            .enumerate()
            .map(|(i, s)| {
                let prefix = if i == state.autocomplete_cursor { "▶ " } else { "  " };
                ListItem::new(format!("{prefix}{s}"))
            })
            .collect();
        let ac_list = List::new(list_items).block(
            Block::default()
                .title(" Suggestions (Tab=Complete) ")
                .borders(Borders::ALL)
                .border_style(Style::default().fg(t.accent())),
        );
        f.render_widget(ac_list, popup);
    }

    if let Some(idx) = state.expanded_tool {
        if let Some(rec) = state.tool_records.get(idx) {
            let popup = centered_rect(if compact { 92 } else { 75 }, 50, area);
            f.render_widget(Clear, popup);
            let card = rec.to_card();
            let body = format!(
                "{}\n\nSummary: {}\n\nOutput:\n{}",
                card_one_line(&card),
                rec.args_summary,
                rec.output_tail
            );
            let modal = Paragraph::new(body).wrap(Wrap { trim: false }).block(
                Block::default()
                    .title(" Tool details (Ctrl-E close, Esc) ")
                    .borders(Borders::ALL)
                    .border_style(Style::default().fg(t.accent())),
            );
            f.render_widget(modal, popup);
            return;
        }
    }

    if let Some(pending) = &state.pending_approval {
        let popup = centered_rect(if compact { 92 } else { 70 }, 55, area);
        f.render_widget(Clear, popup);
        let lines = approval_ui::approval_lines(
            &pending.request,
            &state.mode_label,
            popup.width as usize,
        );
        let modal = Paragraph::new(lines).wrap(Wrap { trim: false }).block(
            Block::default()
                .title(" Approval Required ")
                .borders(Borders::ALL)
                .border_style(Style::default().fg(t.warn())),
        );
        f.render_widget(modal, popup);
        return;
    }

    if let Some((question, options, _)) = &state.pending_question {
        let popup = centered_rect(if compact { 92 } else { 70 }, 40, area);
        f.render_widget(Clear, popup);
        let opts_line = if options.is_empty() {
            String::new()
        } else {
            format!("\nOptions: {}", options.join(", "))
        };
        let modal = Paragraph::new(format!(
            "{question}{opts_line}\n\nAnswer: {}\n\n[Enter] Submit   [Esc] Dismiss",
            state.input
        ))
        .wrap(Wrap { trim: false })
        .block(
            Block::default()
                .title(" Question from Agent ")
                .borders(Borders::ALL)
                .border_style(Style::default().fg(t.accent())),
        );
        f.render_widget(modal, popup);
        return;
    }

    draw_overlay_modal(f, state, compact, area);
}

fn draw_overlay_modal(f: &mut Frame, state: &TuiState, compact: bool, area: Rect) {
    let t = state.theme;
    match &state.modal {
        OverlayModal::None => {}
        OverlayModal::ModelPicker { cursor } => {
            let popup = centered_rect(if compact { 90 } else { 65 }, 55, area);
            f.render_widget(Clear, popup);
            let items: Vec<ListItem> = state
                .model_infos
                .iter()
                .enumerate()
                .map(|(i, info)| {
                    let prefix = if i == *cursor { "▶ " } else { "  " };
                    let text = if state.show_technical_details {
                        format!(
                            "{prefix}[{}] {}",
                            truncate_chars(&info.detail_id, 20),
                            truncate_chars(&info.display, (popup.width as usize).saturating_sub(28))
                        )
                    } else {
                        format!(
                            "{prefix}{}",
                            truncate_chars(&info.display, (popup.width as usize).saturating_sub(6))
                        )
                    };
                    ListItem::new(text)
                })
                .collect();
            let list = List::new(items).block(
                Block::default()
                    .title(" Select Model (Enter=Switch, d=Details, Esc=Close) ")
                    .borders(Borders::ALL)
                    .border_style(Style::default().fg(t.accent())),
            );
            f.render_widget(list, popup);
        }
        OverlayModal::Settings { cursor } => {
            let popup = centered_rect(if compact { 90 } else { 60 }, 45, area);
            f.render_widget(Clear, popup);
            let opts = [
                "Permission Mode: read-only",
                "Permission Mode: supervised",
                "Permission Mode: autonomous",
                "Toggle Theme (Dark / Light)",
            ];
            let items: Vec<ListItem> = opts
                .iter()
                .enumerate()
                .map(|(i, label)| {
                    let prefix = if i == *cursor { "▶ " } else { "  " };
                    ListItem::new(format!("{prefix}{label}"))
                })
                .collect();
            let list = List::new(items).block(
                Block::default()
                    .title(" Settings (Enter=Apply, Esc=Close) ")
                    .borders(Borders::ALL)
                    .border_style(Style::default().fg(t.accent())),
            );
            f.render_widget(list, popup);
        }
        OverlayModal::Sessions { cursor } => {
            let popup = centered_rect(if compact { 90 } else { 65 }, 55, area);
            f.render_widget(Clear, popup);
            let items: Vec<ListItem> = if state.available_sessions.is_empty() {
                vec![ListItem::new("  (no saved sessions in .champ/sessions)")]
            } else {
                state
                    .available_sessions
                    .iter()
                    .enumerate()
                    .map(|(i, row)| {
                        let prefix = if i == *cursor { "▶ " } else { "  " };
                        let label = if state.show_technical_details {
                            format!("{prefix}{} · {}", row.id, row.messages)
                        } else {
                            format!("{prefix}{}", row.label)
                        };
                        ListItem::new(label)
                    })
                    .collect()
            };
            let list = List::new(items).block(
                Block::default()
                    .title(" Sessions (Enter=Resume, k=Delete, d=IDs, Esc=Close) ")
                    .borders(Borders::ALL)
                    .border_style(Style::default().fg(t.accent())),
            );
            f.render_widget(list, popup);
        }
        OverlayModal::Integrations => {
            let popup = centered_rect(if compact { 90 } else { 70 }, 50, area);
            f.render_widget(Clear, popup);
            let info = if state.show_technical_details {
                format!(
                    "MCP Servers: {}\nLSP Servers: {}\nRoute: {}\nWorkspace: {}\n\nPress d for summary, Esc to close.",
                    state.mcp_summary, state.lsp_summary, state.route_label, state.workspace_label
                )
            } else {
                format!(
                    "MCP Servers: {}\nLSP Servers: {}\nWorkspace: {}\n\nPress d for details, Esc to close.",
                    state.mcp_summary, state.lsp_summary, state.workspace_label
                )
            };
            let p = Paragraph::new(info).wrap(Wrap { trim: false }).block(
                Block::default()
                    .title(" Integrations (MCP / LSP) ")
                    .borders(Borders::ALL)
                    .border_style(Style::default().fg(t.accent())),
            );
            f.render_widget(p, popup);
        }
        OverlayModal::Plan => {
            let popup = centered_rect(if compact { 92 } else { 70 }, 55, area);
            f.render_widget(Clear, popup);
            let items: Vec<ListItem> = if state.plan_items.is_empty() {
                vec![ListItem::new(
                    "  No plan items recorded yet (todo_write updates appear here).",
                )]
            } else {
                state
                    .plan_items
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
            let list = List::new(items).block(
                Block::default()
                    .title(" Active Plan (Esc=Close) ")
                    .borders(Borders::ALL)
                    .border_style(Style::default().fg(t.accent())),
            );
            f.render_widget(list, popup);
        }
        OverlayModal::Details => {
            let popup = centered_rect(if compact { 92 } else { 70 }, 65, area);
            f.render_widget(Clear, popup);
            let p = Paragraph::new(context_rail_lines(state))
                .wrap(Wrap { trim: false })
                .block(
                    Block::default()
                        .title(" Workspace Context Details (Esc=Close) ")
                        .borders(Borders::ALL)
                        .border_style(Style::default().fg(t.accent())),
                );
            f.render_widget(p, popup);
        }
        OverlayModal::Jobs { cursor } => {
            let popup = centered_rect(if compact { 92 } else { 70 }, 55, area);
            f.render_widget(Clear, popup);
            let rows = job_rows(&state.workspace);
            let items: Vec<ListItem> = if rows.is_empty() {
                vec![ListItem::new("  No background jobs (.champ/jobs).")]
            } else {
                rows.iter()
                    .enumerate()
                    .map(|(i, row)| {
                        let prefix = if i == *cursor { "▶ " } else { "  " };
                        ListItem::new(format!("{prefix}{row}"))
                    })
                    .collect()
            };
            let list = List::new(items).block(
                Block::default()
                    .title(" Background jobs (x=Kill, Esc=Close) ")
                    .borders(Borders::ALL)
                    .border_style(Style::default().fg(t.accent())),
            );
            f.render_widget(list, popup);
        }
        OverlayModal::Doctor => {
            let popup = centered_rect(if compact { 92 } else { 75 }, 65, area);
            f.render_widget(Clear, popup);
            let body = if state.doctor_report.is_empty() {
                "Press F12 to refresh doctor report.".into()
            } else {
                state.doctor_report.clone()
            };
            let p = Paragraph::new(body).wrap(Wrap { trim: false }).block(
                Block::default()
                    .title(" Champ Doctor (F12=Refresh, Esc=Close) ")
                    .borders(Borders::ALL)
                    .border_style(Style::default().fg(t.ok())),
            );
            f.render_widget(p, popup);
        }
        OverlayModal::Audit => {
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
            let p = Paragraph::new(body).wrap(Wrap { trim: false }).block(
                Block::default()
                    .title(" Audit tail (F9, Esc=Close) ")
                    .borders(Borders::ALL)
                    .border_style(Style::default().fg(t.warn())),
            );
            f.render_widget(p, popup);
        }
        OverlayModal::Policy => {
            let popup = centered_rect(if compact { 92 } else { 70 }, 55, area);
            f.render_widget(Clear, popup);
            let (code, text, _) = crate::policy_cmd::run_policy(&state.workspace, false);
            let body = format!(
                "Active permission profile: {}\nPolicy file: {}\n\n{}\n(exit code {})\n",
                state.mode_label, state.policy_path, text, code
            );
            let p = Paragraph::new(body).wrap(Wrap { trim: false }).block(
                Block::default()
                    .title(" Policy snapshot (F10, Esc=Close) ")
                    .borders(Borders::ALL)
                    .border_style(Style::default().fg(t.warn())),
            );
            f.render_widget(p, popup);
        }
        OverlayModal::RoutingExplain => {
            let popup = centered_rect(if compact { 92 } else { 70 }, 45, area);
            f.render_widget(Clear, popup);
            let body = crate::routing_state::explain_text();
            let p = Paragraph::new(body).wrap(Wrap { trim: false }).block(
                Block::default()
                    .title(" Routing explain (F8, Esc=Close) ")
                    .borders(Borders::ALL)
                    .border_style(Style::default().fg(t.accent())),
            );
            f.render_widget(p, popup);
        }
        OverlayModal::Onboarding => {
            let popup = centered_rect(if compact { 92 } else { 65 }, 40, area);
            f.render_widget(Clear, popup);
            let body = "No LLM providers configured yet.\n\n\
                [Enter] Run quick setup (`champ setup --yes --ollama`)\n\
                [Esc] Dismiss and configure manually (`champ provider` / docs)\n\
                [F1] Reopen this panel";
            let p = Paragraph::new(body).wrap(Wrap { trim: false }).block(
                Block::default()
                    .title(" First-run setup ")
                    .borders(Borders::ALL)
                    .border_style(Style::default().fg(t.accent())),
            );
            f.render_widget(p, popup);
        }
    }
}

fn centered_rect(percent_x: u16, percent_y: u16, r: Rect) -> Rect {
    let vert = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Percentage((100 - percent_y) / 2),
            Constraint::Percentage(percent_y),
            Constraint::Percentage((100 - percent_y) / 2),
        ])
        .split(r);
    Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Percentage((100 - percent_x) / 2),
            Constraint::Percentage(percent_x),
            Constraint::Percentage((100 - percent_x) / 2),
        ])
        .split(vert[1])[1]
}
