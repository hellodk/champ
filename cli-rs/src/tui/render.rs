//! Ratatui rendering for main layout, context rail, autocomplete, and overlay modals.

use std::collections::VecDeque;

use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, List, ListItem, ListState, Paragraph, Wrap};
use ratatui::Frame;

use super::approval_ui;
use super::state::{job_rows, tail_chars, truncate_chars, OverlayModal, TranscriptKind, TuiState};
use super::tool_cards::card_one_line;

/// Compute the exact number of wrapped visual rows for `lines` inside `width`,
/// matching Ratatui 0.29 `Paragraph::wrap(Wrap { trim: false })`.
pub fn wrapped_line_count(lines: &[Line<'_>], width: u16) -> usize {
    if width == 0 {
        return 0;
    }
    let mut total = 0usize;
    let mut pending_ws: VecDeque<u16> = VecDeque::new();
    for line in lines {
        let mut line_width: u16 = 0;
        let mut word_width: u16 = 0;
        let mut whitespace_width: u16 = 0;
        let mut non_whitespace_previous = false;
        let mut pending_line_empty = true;
        let mut pending_word_empty = true;
        let mut emitted: usize = 0;
        pending_ws.clear();

        for grapheme in line.styled_graphemes(Style::default()) {
            let sym = grapheme.symbol;
            let is_whitespace =
                sym == "\u{200b}" || (sym.chars().all(char::is_whitespace) && sym != "\u{00a0}");
            let symbol_width = Span::raw(sym).width() as u16;
            if symbol_width > width {
                continue;
            }
            let word_found = non_whitespace_previous && is_whitespace;
            let untrimmed_overflow =
                pending_line_empty && word_width + whitespace_width + symbol_width > width;

            if word_found || untrimmed_overflow {
                if !pending_ws.is_empty() || !pending_word_empty {
                    pending_line_empty = false;
                }
                line_width += whitespace_width + word_width;
                pending_ws.clear();
                whitespace_width = 0;
                word_width = 0;
                pending_word_empty = true;
            }

            let line_full = line_width >= width;
            let pending_word_overflow =
                symbol_width > 0 && line_width + whitespace_width + word_width >= width;

            if line_full || pending_word_overflow {
                let mut remaining_width = width.saturating_sub(line_width);
                emitted += 1;
                pending_line_empty = true;
                line_width = 0;

                while let Some(&w) = pending_ws.front() {
                    if w > remaining_width {
                        break;
                    }
                    whitespace_width -= w;
                    remaining_width -= w;
                    pending_ws.pop_front();
                }

                if is_whitespace && pending_ws.is_empty() {
                    continue;
                }
            }

            if is_whitespace {
                whitespace_width += symbol_width;
                pending_ws.push_back(symbol_width);
            } else {
                word_width += symbol_width;
                pending_word_empty = false;
            }
            non_whitespace_previous = !is_whitespace;
        }

        if pending_line_empty && pending_word_empty && !pending_ws.is_empty() {
            emitted += 1;
        }
        if !pending_line_empty || !pending_ws.is_empty() || !pending_word_empty {
            emitted += 1;
        }
        if emitted == 0 {
            emitted = 1;
        }
        total += emitted;
    }
    total
}

fn context_percent(tokens_est: usize, context_window: usize) -> usize {
    tokens_est
        .saturating_mul(100)
        .checked_div(context_window)
        .unwrap_or(0)
        .min(100)
}

pub fn context_rail_lines<'a>(state: &TuiState) -> Vec<Line<'a>> {
    let t = state.theme;
    let pct = context_percent(state.tokens_est, state.context_window);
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

    let input_rows = state.input.split('\n').count().clamp(1, 5) as u16;
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3),
            Constraint::Min(4),
            Constraint::Length(1),
            Constraint::Length(input_rows + 2),
        ])
        .split(area);

    let ctx_pct = context_percent(state.tokens_est, state.context_window);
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
        for (i, raw_l) in item.text.split('\n').enumerate() {
            let l = raw_l.strip_suffix('\r').unwrap_or(raw_l);
            if i == 0 {
                lines.push(Line::from(vec![
                    Span::styled(prefix, Style::default().fg(color).add_modifier(Modifier::BOLD)),
                    Span::styled(l.to_string(), Style::default().fg(t.fg())),
                ]));
            } else if l.is_empty() {
                lines.push(Line::from(""));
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
        let single_line: String = state
            .reasoning_buf
            .chars()
            .map(|c| if c == '\n' || c == '\r' || c == '\t' { ' ' } else { c })
            .collect();
        lines.push(Line::from(vec![
            Span::styled("[thinking] ", Style::default().fg(t.muted())),
            Span::styled(
                tail_chars(&single_line, 120),
                Style::default().fg(t.muted()),
            ),
        ]));
    }
    if !state.streaming_buf.is_empty() {
        for (i, raw_l) in state.streaming_buf.split('\n').enumerate() {
            let l = raw_l.strip_suffix('\r').unwrap_or(raw_l);
            if i == 0 {
                lines.push(Line::from(vec![
                    Span::styled(
                        "Champ: ",
                        Style::default().fg(t.ok()).add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(l.to_string(), Style::default().fg(t.fg())),
                ]));
            } else if l.is_empty() {
                lines.push(Line::from(""));
            } else {
                lines.push(Line::from(Span::styled(
                    format!("  {l}"),
                    Style::default().fg(t.fg()),
                )));
            }
        }
    }

    let inner_w = chat_area.width.saturating_sub(2);
    let inner_h = chat_area.height.saturating_sub(2) as usize;
    let total_lines = wrapped_line_count(&lines, inner_w);
    let max_scroll = total_lines.saturating_sub(inner_h).min(u16::MAX as usize) as u16;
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

    let cursor_pos = state.cursor_pos.min(state.input.len());
    let before_cursor = &state.input[..cursor_pos];
    let cursor_line_idx = before_cursor.bytes().filter(|&b| b == b'\n').count();
    let line_start = before_cursor.rfind('\n').map(|i| i + 1).unwrap_or(0);
    let cursor_disp_w = Line::raw(&before_cursor[line_start..]).width();
    let input_inner_w = chunks[3].width.saturating_sub(2) as usize;
    let input_inner_h = input_rows as usize;
    let input_v_scroll = cursor_line_idx.saturating_sub(input_inner_h.saturating_sub(1));
    let input_h_scroll = if input_inner_w == 0 {
        0
    } else {
        cursor_disp_w.saturating_sub(input_inner_w.saturating_sub(1))
    };

    let input = Paragraph::new(state.input.as_str())
        .scroll((input_v_scroll as u16, input_h_scroll as u16))
        .block(
            Block::default()
                .title(" Prompt (/ commands, @ files, Shift+Enter newline) ")
                .borders(Borders::ALL)
                .border_style(Style::default().fg(t.accent())),
        );
    f.render_widget(input, chunks[3]);

    let has_blocking_overlay = state.pending_approval.is_some()
        || state.pending_question.is_some()
        || state.expanded_tool.is_some()
        || state.modal != OverlayModal::None;
    if !has_blocking_overlay {
        let cursor_col = chunks[3]
            .x
            .saturating_add(1 + cursor_disp_w.saturating_sub(input_h_scroll) as u16)
            .min(chunks[3].x.saturating_add(chunks[3].width.saturating_sub(2)));
        let cursor_row = chunks[3]
            .y
            .saturating_add(1 + cursor_line_idx.saturating_sub(input_v_scroll) as u16)
            .min(chunks[3].y.saturating_add(chunks[3].height.saturating_sub(2)));
        f.set_cursor_position((cursor_col, cursor_row));
    }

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
        let selected_ac = state.autocomplete_cursor.min(ac_items.len().saturating_sub(1));
        let list_items: Vec<ListItem> = ac_items
            .iter()
            .enumerate()
            .map(|(i, s)| {
                let prefix = if i == selected_ac { "▶ " } else { "  " };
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

    if let Some(pq) = &state.pending_question {
        let popup = centered_rect(if compact { 92 } else { 70 }, 45, area);
        f.render_widget(Clear, popup);
        let block = Block::default()
            .title(" Question from Agent ")
            .borders(Borders::ALL)
            .border_style(Style::default().fg(t.accent()));
        let inner = block.inner(popup);
        f.render_widget(block, popup);

        let q_chunks = Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Min(2),
                Constraint::Length(1),
                Constraint::Length(1),
            ])
            .split(inner);
        let opts_line = if pq.options.is_empty() {
            String::new()
        } else {
            format!("\nOptions: {}", pq.options.join(", "))
        };
        let q_body = Paragraph::new(format!("{}{opts_line}", pq.question))
            .wrap(Wrap { trim: false });
        f.render_widget(q_body, q_chunks[0]);

        let ans_cursor = pq.cursor.min(pq.answer.len());
        let ans_disp_w = 8 + Line::raw(&pq.answer[..ans_cursor]).width();
        let qw = q_chunks[1].width as usize;
        let ans_h_scroll = if qw == 0 {
            0
        } else {
            ans_disp_w.saturating_sub(qw.saturating_sub(1))
        };
        let ans_para = Paragraph::new(format!("Answer: {}", pq.answer))
            .scroll((0, ans_h_scroll as u16));
        f.render_widget(ans_para, q_chunks[1]);
        f.render_widget(
            Paragraph::new("[Enter] Submit   [Esc] Dismiss").style(Style::default().fg(t.muted())),
            q_chunks[2],
        );
        if q_chunks[1].width > 0 && q_chunks[1].height > 0 {
            let cx = q_chunks[1]
                .x
                .saturating_add(ans_disp_w.saturating_sub(ans_h_scroll) as u16)
                .min(q_chunks[1].right().saturating_sub(1));
            f.set_cursor_position((cx, q_chunks[1].y));
        }
        return;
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
            let title = format!(
                " Tool details ({}/{}) — Ctrl+E next, ←/→ browse, Esc close ",
                idx + 1,
                state.tool_records.len()
            );
            let modal = Paragraph::new(body).wrap(Wrap { trim: false }).block(
                Block::default()
                    .title(title)
                    .borders(Borders::ALL)
                    .border_style(Style::default().fg(t.accent())),
            );
            f.render_widget(modal, popup);
            return;
        }
    }

    draw_overlay_modal(f, state, compact, area);
}

fn draw_overlay_modal(f: &mut Frame, state: &TuiState, compact: bool, area: Rect) {
    let t = state.theme;
    match &state.modal {
        OverlayModal::None => {}
        OverlayModal::ModelPicker { cursor, filter } => {
            let popup = centered_rect(if compact { 90 } else { 70 }, 60, area);
            f.render_widget(Clear, popup);
            let outer = Block::default()
                .title(" Select Model (Type to filter, Enter=Switch, Esc=Close) ")
                .borders(Borders::ALL)
                .border_style(Style::default().fg(t.accent()));
            let inner = outer.inner(popup);
            f.render_widget(outer, popup);

            let mp_chunks = Layout::default()
                .direction(Direction::Vertical)
                .constraints([Constraint::Length(1), Constraint::Min(1)])
                .split(inner);

            let filter_line = Line::from(vec![
                Span::styled("Filter: ", Style::default().fg(t.muted())),
                Span::styled(
                    if filter.is_empty() {
                        "(type endpoint, provider, or model)"
                    } else {
                        filter.as_str()
                    },
                    Style::default().fg(if filter.is_empty() { t.muted() } else { t.fg() }),
                ),
            ]);
            f.render_widget(Paragraph::new(filter_line), mp_chunks[0]);

            let filtered = state.filtered_model_infos(filter);
            let max_w = (mp_chunks[1].width as usize).saturating_sub(4);
            let (items, selected): (Vec<ListItem>, Option<usize>) = if filtered.is_empty() {
                (vec![ListItem::new("  (no models match filter)")], None)
            } else {
                let sel = (*cursor).min(filtered.len().saturating_sub(1));
                let list_items = filtered
                    .iter()
                    .map(|info| {
                        let active = if state.is_active_model(info) { "* " } else { "  " };
                        let ep = if info.detail_id.is_empty() {
                            info.provider.as_str()
                        } else {
                            info.detail_id.as_str()
                        };
                        let raw = format!("{active}[{ep}] {} ({})", info.model, info.provider);
                        ListItem::new(truncate_chars(&raw, max_w))
                    })
                    .collect();
                (list_items, Some(sel))
            };
            let list = List::new(items)
                .highlight_symbol("▶ ")
                .highlight_style(Style::default().fg(t.accent()).add_modifier(Modifier::BOLD));
            let mut list_state = ListState::default().with_selected(selected);
            f.render_stateful_widget(list, mp_chunks[1], &mut list_state);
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
            let (items, selected): (Vec<ListItem>, Option<usize>) =
                if state.available_sessions.is_empty() {
                    (
                        vec![ListItem::new("  (no saved sessions in .champ/sessions)")],
                        None,
                    )
                } else {
                    let sel = (*cursor).min(state.available_sessions.len().saturating_sub(1));
                    let rows = state
                        .available_sessions
                        .iter()
                        .map(|row| {
                            let label = if state.show_technical_details {
                                format!("{} · {} msgs", row.id, row.messages)
                            } else {
                                row.label.clone()
                            };
                            ListItem::new(label)
                        })
                        .collect();
                    (rows, Some(sel))
                };
            let list = List::new(items)
                .highlight_symbol("▶ ")
                .highlight_style(Style::default().fg(t.accent()).add_modifier(Modifier::BOLD))
                .block(
                    Block::default()
                        .title(" Sessions (Enter=Resume, k=Delete, d=IDs, Esc=Close) ")
                        .borders(Borders::ALL)
                        .border_style(Style::default().fg(t.accent())),
                );
            let mut list_state = ListState::default().with_selected(selected);
            f.render_stateful_widget(list, popup, &mut list_state);
        }
        OverlayModal::Integrations => {
            let popup = centered_rect(if compact { 90 } else { 72 }, 55, area);
            f.render_widget(Clear, popup);
            let mut lines = vec![
                format!("MCP Servers: {}", state.mcp_summary),
            ];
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
            let p = Paragraph::new(lines.join("\n")).wrap(Wrap { trim: false }).block(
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
            let (items, selected): (Vec<ListItem>, Option<usize>) = if rows.is_empty() {
                (vec![ListItem::new("  No background jobs (.champ/jobs).")], None)
            } else {
                let sel = (*cursor).min(rows.len().saturating_sub(1));
                let list_items = rows.into_iter().map(ListItem::new).collect();
                (list_items, Some(sel))
            };
            let list = List::new(items)
                .highlight_symbol("▶ ")
                .highlight_style(Style::default().fg(t.accent()).add_modifier(Modifier::BOLD))
                .block(
                    Block::default()
                        .title(" Background jobs (x=Kill, Esc=Close) ")
                        .borders(Borders::ALL)
                        .border_style(Style::default().fg(t.accent())),
                );
            let mut list_state = ListState::default().with_selected(selected);
            f.render_stateful_widget(list, popup, &mut list_state);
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
