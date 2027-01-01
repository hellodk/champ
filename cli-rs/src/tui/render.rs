//! Ratatui rendering for main layout, context rail, autocomplete, and overlay modals.

use std::collections::VecDeque;

use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, List, ListItem, ListState, Paragraph, Wrap};
use ratatui::Frame;

use super::approval_ui;
use super::state::{
    format_model_display_name, job_rows, short_host_from_url, truncate_chars, EndpointHealthStatus,
    EndpointModalMode, ModelPickerRow, OverlayModal, TuiState,
};
use super::tool_cards::card_one_line_with_max_width;

/// Replace raw `\t` characters with space-padded columns so terminal tab-stop
/// expansion can never push Ratatui modal borders out of alignment or leave
/// unpainted cell debris behind.
pub fn expand_tabs_for_tui(text: &str) -> String {
    text.lines()
        .map(|line| {
            if !line.contains('\t') {
                return line.to_string();
            }
            let parts: Vec<&str> = line.split('\t').collect();
            if parts.len() == 3 {
                format!("{:<5} {:<14} {}", parts[0], parts[1], parts[2])
            } else {
                parts.join("    ")
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn blink_caret(tick: usize) -> &'static str {
    super::animations::blinking_caret(tick)
}

fn health_style(t: super::state::TuiTheme, status: &EndpointHealthStatus) -> Style {
    match status {
        EndpointHealthStatus::Online { .. } => Style::default().fg(t.ok()),
        EndpointHealthStatus::AuthError(_) | EndpointHealthStatus::InvalidConfig(_) => {
            Style::default().fg(t.warn())
        }
        EndpointHealthStatus::Offline(_) => Style::default().fg(t.err()),
        EndpointHealthStatus::Checking => Style::default().fg(t.accent()),
        EndpointHealthStatus::Disabled
        | EndpointHealthStatus::Unknown
        | EndpointHealthStatus::Empty
        | EndpointHealthStatus::NoModel => Style::default().fg(t.muted()),
    }
}

fn apply_selection_highlight(
    buf: &mut ratatui::buffer::Buffer,
    start: (u16, u16),
    end: (u16, u16),
) {
    let (s, e) = if (start.1, start.0) <= (end.1, end.0) {
        (start, end)
    } else {
        (end, start)
    };
    let area = buf.area;
    for y in s.1..=e.1 {
        if y < area.y || y >= area.bottom() {
            continue;
        }
        let x0 = if y == s.1 { s.0 } else { area.x };
        let x1 = if y == e.1 {
            e.0
        } else {
            area.right().saturating_sub(1)
        };
        for x in x0..=x1 {
            if x < area.x || x >= area.right() {
                continue;
            }
            if let Some(cell) = buf.cell_mut((x, y)) {
                cell.set_style(cell.style().add_modifier(Modifier::REVERSED));
            }
        }
    }
}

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
    let tokens = crate::tui::theme::ThemeTokens::for_theme(t);
    let pct = context_percent(state.tokens_est, state.context_window);
    let mode_color = match state.mode_label.as_str() {
        "read-only" => tokens.sem_read,
        "autonomous" => tokens.error,
        _ => tokens.warning,
    };
    let bar_width = 12usize;
    let filled = (pct.saturating_mul(bar_width)) / 100;
    let bar_filled = "█".repeat(filled);
    let bar_empty = "░".repeat(bar_width.saturating_sub(filled));
    let ctx_color = if pct >= 88 {
        tokens.error
    } else if pct >= 70 {
        tokens.warning
    } else {
        tokens.success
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
                truncate_chars(
                    &format!("{} · {}", state.provider_label, state.model_label),
                    24,
                ),
                Style::default().fg(t.accent()),
            ),
        ]),
        Line::from(vec![
            Span::styled("Mode: ", Style::default().fg(t.muted())),
            Span::styled(
                state.mode_label.clone(),
                Style::default().fg(mode_color).add_modifier(Modifier::BOLD),
            ),
        ]),
        Line::from(vec![
            Span::styled("Context: ", Style::default().fg(t.muted())),
            Span::styled(
                format!(
                    "{pct}% ({}/{}t)",
                    state.tokens_est, state.context_window
                ),
                Style::default().fg(if pct >= 88 {
                    t.err()
                } else if pct >= 70 {
                    t.warn()
                } else {
                    t.ok()
                }),
            ),
        ]),
        Line::from(vec![
            Span::styled("  ", Style::default()),
            Span::styled(bar_filled, Style::default().fg(ctx_color)),
            Span::styled(bar_empty, Style::default().fg(tokens.border)),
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
        Line::from(vec![
            Span::styled("Sandbox: ", Style::default().fg(t.muted())),
            {
                let (active, label) = crate::agent::jobs::sandbox_status();
                Span::styled(
                    truncate_chars(&label, 28),
                    Style::default().fg(if active { t.ok() } else { t.warn() }),
                )
            },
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

pub fn strip_buffer_colors(buf: &mut ratatui::buffer::Buffer) {
    for cell in &mut buf.content {
        cell.set_fg(ratatui::style::Color::Reset);
        cell.set_bg(ratatui::style::Color::Reset);
    }
}

pub fn draw_ui(f: &mut Frame, state: &mut TuiState) {
    draw_ui_inner(f, state);
    if super::animations::no_color_enabled() {
        strip_buffer_colors(f.buffer_mut());
    }
}

fn draw_ui_inner(f: &mut Frame, state: &mut TuiState) {
    super::cockpit_render::draw_v8_layout(f, state);
    let t = state.theme;
    let area = f.area();
    let compact = area.width < 80;
    let _wide = area.width >= 100;

    let has_blocking_overlay = state.pending_approval.is_some()
        || state.pending_question.is_some()
        || state.expanded_tool.is_some()
        || state.show_keybindings
        || state.modal != OverlayModal::None;
    if !has_blocking_overlay {
        if let Some(input_rect) = state.input_inner_rect {
            if input_rect.width > 0 && input_rect.height > 0 {
                let visual_rows =
                    super::state::wrap_input_rows(&state.input, input_rect.width as usize);
                let (cur_row, cur_col) =
                    super::state::cursor_visual_pos(&visual_rows, &state.input, state.cursor_pos);
                let vis_row = cur_row.saturating_sub(state.input_scroll) as u16;
                let cursor_col = input_rect
                    .x
                    .saturating_add(cur_col as u16)
                    .min(input_rect.right().saturating_sub(1));
                let cursor_row = input_rect
                    .y
                    .saturating_add(vis_row)
                    .min(input_rect.bottom().saturating_sub(1));
                f.set_cursor_position((cursor_col, cursor_row));
            }
        }
    }

    state.click_regions.autocomplete_popup_rect = None;
    state.click_regions.autocomplete_rows.clear();
    let ac_items = state.active_autocomplete();
    if !ac_items.is_empty() && area.height >= 12 {
        let h = (ac_items.len() as u16 + 2).min(8);
        let popup_y = area.y + area.height.saturating_sub(6 + h);
        let popup = Rect::new(area.x, popup_y, area.width.min(72), h);
        f.render_widget(Clear, popup);
        let selected_ac = state
            .autocomplete_cursor
            .min(ac_items.len().saturating_sub(1));
        let list_items: Vec<ListItem> = ac_items
            .iter()
            .map(|s| ListItem::new(format!("  {s}")))
            .collect();
        let ac_list = List::new(list_items)
            .style(modal_surface_style(t))
            .highlight_symbol("▶ ")
            .highlight_style(
                    Style::default()
                        .fg(super::theme::ThemeTokens::for_theme(t).accent)
                        .bg(super::theme::ThemeTokens::for_theme(t).selected_bg)
                        .add_modifier(Modifier::BOLD),
                )
            .block(
                Block::default()
                    .title(" Suggestions (Tab=Complete, Click/Scroll) ")
                    .borders(Borders::ALL)
                    .border_style(Style::default().fg(t.accent()))
                    .style(modal_surface_style(t)),
            );
        let mut list_state = ListState::default().with_selected(Some(selected_ac));
        let inner = Rect::new(
            popup.x.saturating_add(1),
            popup.y.saturating_add(1),
            popup.width.saturating_sub(2),
            popup.height.saturating_sub(2),
        );
        f.render_stateful_widget(ac_list, popup, &mut list_state);
        state.click_regions.autocomplete_popup_rect = Some(popup);
        let ac_offset = list_state.offset();
        let max_vis = inner.height as usize;
        for vis in 0..max_vis {
            let idx = ac_offset + vis;
            if idx >= ac_items.len() {
                break;
            }
            state.click_regions.autocomplete_rows.push((
                Rect::new(inner.x, inner.y + vis as u16, inner.width, 1),
                idx,
            ));
        }
    }

    if let Some(pending) = &state.pending_approval {
        let popup = centered_rect(if compact { 92 } else { 70 }, 55, area);
        f.render_widget(Clear, popup);
        let lines = approval_ui::approval_lines_for_theme(
            &pending.request,
            &state.mode_label,
            popup.width as usize,
            t,
        );
        let approval_border = if state.mode_label == "read-only" {
            t.err()
        } else {
            t.warn()
        };
        let modal = Paragraph::new(lines)
            .style(modal_surface_style(t))
            .wrap(Wrap { trim: false })
            .block(
                Block::default()
                    .title(" Approval Required ")
                    .borders(Borders::ALL)
                    .border_style(Style::default().fg(approval_border))
                    .style(modal_surface_style(t)),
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
            .border_style(Style::default().fg(t.accent()))
            .style(modal_surface_style(t));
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
        let mut q_lines = vec![Line::from(Span::styled(
            pq.question.clone(),
            Style::default().fg(t.fg()).add_modifier(Modifier::BOLD),
        ))];
        if !pq.options.is_empty() {
            let mut spans = vec![Span::styled("Options: ", Style::default().fg(t.muted()))];
            for (idx, opt) in pq.options.iter().enumerate() {
                if idx > 0 {
                    spans.push(Span::styled("  ", Style::default().fg(t.muted())));
                }
                spans.push(Span::styled(
                    format!(" {} ", opt),
                    Style::default()
                        .fg(t.accent())
                        .bg(t.elevated_bg())
                        .add_modifier(Modifier::BOLD),
                ));
            }
            q_lines.push(Line::from(spans));
        }
        let q_body = Paragraph::new(q_lines)
            .style(modal_surface_style(t))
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
        let ans_para = Paragraph::new(Line::from(vec![
            Span::styled(
                "Answer: ",
                Style::default().fg(t.accent()).add_modifier(Modifier::BOLD),
            ),
            Span::styled(pq.answer.clone(), Style::default().fg(t.fg())),
        ]))
        .style(modal_surface_style(t))
        .scroll((0, ans_h_scroll as u16));
        f.render_widget(ans_para, q_chunks[1]);
        f.render_widget(
            Paragraph::new("[Enter] Submit   [Esc] Dismiss")
                .style(Style::default().bg(t.llm_card_bg()).fg(t.muted())),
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
            let card_max_width = (popup.width.saturating_sub(4) as usize).max(20);
            let body = format!(
                "{}\n\nSummary: {}\n\nOutput:\n{}",
                card_one_line_with_max_width(&card, card_max_width),
                rec.args_summary,
                rec.expanded_output()
            );
            let title = format!(
                " Tool details ({}/{}) — Ctrl+E next, ←/→ browse, y/c copy, Esc close ",
                idx + 1,
                state.tool_records.len()
            );
            let modal = Paragraph::new(body)
                .style(modal_surface_style(t))
                .wrap(Wrap { trim: false })
                .block(
                    Block::default()
                        .title(title)
                        .borders(Borders::ALL)
                        .border_style(Style::default().fg(t.accent()))
                        .style(modal_surface_style(t)),
                );
            f.render_widget(modal, popup);
            return;
        }
    }

    draw_overlay_modal(f, state, compact, area);

    // Snapshot rendered cells for drag-to-copy text selection
    state.last_frame_cells = super::cell_text::FrameCellSnapshot::snapshot_buffer(f.buffer_mut());

    // Highlight active mouse text selection
    if let Some(sel) = state.text_selection {
        if sel.start != sel.end {
            apply_selection_highlight(f.buffer_mut(), sel.start, sel.end);
        }
    }

    // Brief copy confirmation toast
    if let Some((ref msg, created_tick)) = state.copy_toast {
        if state.tick.saturating_sub(created_tick) < 42 {
            let label = format!(" ✓ {msg} ");
            let w = (Span::raw(&label).width() as u16).min(area.width.saturating_sub(2));
            if w > 2 && area.height > 1 {
                let toast_rect = Rect::new(area.right().saturating_sub(w + 1), area.y, w, 1);
                f.render_widget(
                    Paragraph::new(label).style(
                        Style::default()
                            .bg(t.ok())
                            .fg(t.bg())
                            .add_modifier(Modifier::BOLD),
                    ),
                    toast_rect,
                );
            }
        } else {
            state.copy_toast = None;
        }
    }
}

fn modal_surface_style(t: super::state::TuiTheme) -> Style {
    Style::default().bg(t.llm_card_bg()).fg(t.fg())
}

fn record_list_rows(state: &mut TuiState, inner: Rect, total_rows: usize, offset: usize) {
    state.click_regions.modal_list_rows.clear();
    let max_vis = inner.height as usize;
    for vis in 0..max_vis {
        let idx = offset + vis;
        if idx >= total_rows {
            break;
        }
        state.click_regions.modal_list_rows.push((
            Rect::new(inner.x, inner.y + vis as u16, inner.width, 1),
            idx,
        ));
    }
}

fn modal_popup_rect(modal: &OverlayModal, compact: bool, area: Rect) -> Option<Rect> {
    let (px, py) = match modal {
        OverlayModal::None => return None,
        OverlayModal::KeybindingsHelp => (if compact { 92 } else { 72 }, 55),
        OverlayModal::ModelPicker { .. } => (if compact { 94 } else { 76 }, 68),
        OverlayModal::Settings { .. } => (if compact { 90 } else { 60 }, 45),
        OverlayModal::Sessions { .. } => (if compact { 92 } else { 74 }, 62),
        OverlayModal::ConfirmPruneStaleSessions { .. } => (if compact { 88 } else { 55 }, 24),
        OverlayModal::ConfirmSessionDelete { .. } => (if compact { 88 } else { 55 }, 24),
        OverlayModal::Integrations => (if compact { 90 } else { 72 }, 55),
        OverlayModal::Plan => (if compact { 92 } else { 70 }, 55),
        OverlayModal::Details => (if compact { 92 } else { 70 }, 65),
        OverlayModal::Jobs { .. } => (if compact { 92 } else { 70 }, 55),
        OverlayModal::Doctor => (if compact { 92 } else { 75 }, 65),
        OverlayModal::Audit => (if compact { 92 } else { 75 }, 60),
        OverlayModal::Logs => (if compact { 92 } else { 78 }, 62),
        OverlayModal::Policy => (if compact { 92 } else { 70 }, 55),
        OverlayModal::RoutingExplain => (if compact { 92 } else { 70 }, 45),
        OverlayModal::Onboarding(_) => (if compact { 92 } else { 74 }, 64),
        OverlayModal::Endpoints(_) => (if compact { 94 } else { 82 }, 64),
        OverlayModal::ActionPalette { .. } => (if compact { 92 } else { 70 }, 60),
    };
    Some(centered_rect(px, py, area))
}

fn dim_buffer_scrim(buf: &mut ratatui::buffer::Buffer) {
    if super::animations::no_color_enabled() {
        return;
    }
    let area = buf.area;
    for y in area.top()..area.bottom() {
        for x in area.left()..area.right() {
            if let Some(cell) = buf.cell_mut((x, y)) {
                cell.modifier.insert(Modifier::DIM);
            }
        }
    }
}

fn wrap_plain_text_to_width(text: &str, max_width: usize) -> String {
    let w = max_width.max(8);
    let mut out = Vec::new();
    for raw in text.split('\n') {
        let line = raw.strip_suffix('\r').unwrap_or(raw);
        if line.is_empty() {
            out.push(String::new());
            continue;
        }
        let mut cur = String::new();
        let mut cur_w = 0usize;
        for ch in line.chars() {
            if ch.is_control() && ch != '\t' {
                continue;
            }
            let cw = if ch == '\t' {
                4
            } else {
                Span::raw(ch.to_string()).width()
            };
            if cur_w + cw > w && !cur.is_empty() {
                out.push(std::mem::take(&mut cur));
                cur_w = 0;
            }
            cur.push(ch);
            cur_w += cw;
        }
        if !cur.is_empty() {
            out.push(cur);
        }
    }
    out.join("\n")
}

fn draw_overlay_modal(f: &mut Frame, state: &mut TuiState, compact: bool, area: Rect) {
    let t = state.theme;
    state.click_regions.modal_list_rows.clear();
    if state.modal != OverlayModal::None {
        dim_buffer_scrim(f.buffer_mut());
    }
    let area = state.modal_transition.interpolate_rect(area);
    if state.modal != OverlayModal::None {
        state.click_regions.modal_rect = modal_popup_rect(&state.modal, compact, area);
    } else if !state.show_keybindings {
        state.click_regions.modal_rect = None;
    }
    match &state.modal {
        OverlayModal::None => {}
        OverlayModal::ModelPicker { cursor, filter } => {
            let popup = centered_rect(if compact { 94 } else { 76 }, 68, area);
            f.render_widget(Clear, popup);
            let outer = Block::default()
                .title(
                    " Select Model (Type to filter, Enter=Switch, Tab=IDs, Drag=Copy, Esc=Close) ",
                )
                .borders(Borders::ALL)
                .border_type(ratatui::widgets::BorderType::Rounded)
                .border_style(Style::default().fg(t.accent()))
                .style(modal_surface_style(t));
            let inner = outer.inner(popup);
            f.render_widget(outer, popup);

            let mp_chunks = Layout::default()
                .direction(Direction::Vertical)
                .constraints([
                    Constraint::Length(1),
                    Constraint::Length(1),
                    Constraint::Min(1),
                ])
                .split(inner);

            let caret = blink_caret(state.tick);
            let filter_line = if filter.is_empty() {
                Line::from(vec![
                    Span::styled("Filter: ", Style::default().fg(t.muted())),
                    Span::styled(caret, Style::default().fg(t.accent())),
                    Span::styled(
                        "(type model, endpoint name, or provider)",
                        Style::default().fg(t.muted()),
                    ),
                ])
            } else {
                Line::from(vec![
                    Span::styled("Filter: ", Style::default().fg(t.muted())),
                    Span::styled(filter.as_str(), Style::default().fg(t.fg())),
                    Span::styled(caret, Style::default().fg(t.accent())),
                ])
            };
            f.render_widget(
                Paragraph::new(filter_line).style(modal_surface_style(t)),
                mp_chunks[0],
            );
            if mp_chunks[0].width > 8 && mp_chunks[0].height > 0 {
                let cx = mp_chunks[0]
                    .x
                    .saturating_add(8 + Line::raw(filter.as_str()).width() as u16)
                    .min(mp_chunks[0].right().saturating_sub(1));
                f.set_cursor_position((cx, mp_chunks[0].y));
            }

            let rows = state.grouped_model_picker_rows(filter);
            let total_selectable = state.model_picker_selectable_count(filter);
            let clamped_cursor = (*cursor).min(total_selectable.saturating_sub(1));

            let mut list_items: Vec<ListItem> = Vec::with_capacity(rows.len());
            let mut visual_to_selectable: Vec<Option<usize>> = Vec::with_capacity(rows.len());
            let mut selected_visual_idx: Option<usize> = None;
            let max_w = (mp_chunks[2].width as usize).saturating_sub(3);

            let has_models = rows
                .iter()
                .any(|r| matches!(r, ModelPickerRow::Model { .. }));
            if !has_models && !filter.is_empty() {
                list_items.push(ListItem::new(Span::styled(
                    "  (no models match filter)",
                    Style::default().fg(t.muted()),
                )));
                visual_to_selectable.push(None);
            }

            for row in &rows {
                let visual_idx = list_items.len();
                match row {
                    ModelPickerRow::GroupHeader {
                        endpoint_id,
                        endpoint_name,
                        base_url,
                        provider: _,
                    } => {
                        let health = state
                            .endpoint_health
                            .get(endpoint_id)
                            .cloned()
                            .unwrap_or(EndpointHealthStatus::Unknown);
                        let host = short_host_from_url(base_url);
                        let id_suffix = if state.show_technical_details && !endpoint_id.is_empty() {
                            format!(" [id:{endpoint_id}]")
                        } else {
                            String::new()
                        };
                        let meta = if host.is_empty() || endpoint_name.contains(&host) {
                            id_suffix
                        } else {
                            format!(" · {host}{id_suffix}")
                        };
                        list_items.push(ListItem::new(Line::from(vec![
                            Span::styled(
                                format!("── {endpoint_name}  "),
                                Style::default().fg(t.fg()).add_modifier(Modifier::BOLD),
                            ),
                            Span::styled(health.badge(), health_style(t, &health)),
                            Span::styled(meta, Style::default().fg(t.muted())),
                        ])));
                        visual_to_selectable.push(None);
                    }
                    ModelPickerRow::Model {
                        selectable_idx,
                        info,
                    } => {
                        let is_sel = *selectable_idx == clamped_cursor;
                        if is_sel {
                            selected_visual_idx = Some(visual_idx);
                        }
                        let prefix = if is_sel { "▶ " } else { "  " };
                        let active = if state.is_active_model(info) {
                            "* "
                        } else {
                            "  "
                        };
                        let caps = if info.capabilities.is_empty() {
                            String::new()
                        } else {
                            format!(
                                "  {}",
                                info.capabilities
                                    .iter()
                                    .map(|c| format!("[{c}]"))
                                    .collect::<Vec<_>>()
                                    .join(" ")
                            )
                        };
                        let display_model = format_model_display_name(&info.model);
                        let model_text =
                            truncate_chars(&format!("{prefix}{active}{display_model}"), max_w);
                        let style = if is_sel {
                            Style::default().fg(t.accent()).add_modifier(Modifier::BOLD)
                        } else {
                            Style::default().fg(t.fg())
                        };
                        list_items.push(ListItem::new(Line::from(vec![
                            Span::styled(model_text, style),
                            Span::styled(caps, Style::default().fg(t.muted())),
                        ])));
                        visual_to_selectable.push(Some(*selectable_idx));
                    }
                    ModelPickerRow::ActionsHeader => {
                        list_items.push(ListItem::new(Span::styled(
                            "── Actions ──",
                            Style::default().fg(t.muted()),
                        )));
                        visual_to_selectable.push(None);
                    }
                    ModelPickerRow::ManageModels { selectable_idx } => {
                        let is_sel = *selectable_idx == clamped_cursor;
                        if is_sel {
                            selected_visual_idx = Some(visual_idx);
                        }
                        let prefix = if is_sel { "▶ " } else { "  " };
                        let style = if is_sel {
                            Style::default().fg(t.accent()).add_modifier(Modifier::BOLD)
                        } else {
                            Style::default().fg(t.accent())
                        };
                        list_items.push(ListItem::new(Span::styled(
                            format!("{prefix}✎ Manage Models (add, search, verify, caps, ctx)"),
                            style,
                        )));
                        visual_to_selectable.push(Some(*selectable_idx));
                    }
                    ModelPickerRow::AddEndpoint { selectable_idx } => {
                        let is_sel = *selectable_idx == clamped_cursor;
                        if is_sel {
                            selected_visual_idx = Some(visual_idx);
                        }
                        let prefix = if is_sel { "▶ " } else { "  " };
                        let style = if is_sel {
                            Style::default().fg(t.accent()).add_modifier(Modifier::BOLD)
                        } else {
                            Style::default().fg(t.accent())
                        };
                        list_items.push(ListItem::new(Span::styled(
                            format!("{prefix}+ Add / Onboard Endpoint"),
                            style,
                        )));
                        visual_to_selectable.push(Some(*selectable_idx));
                    }
                    ModelPickerRow::ManageEndpoints { selectable_idx } => {
                        let is_sel = *selectable_idx == clamped_cursor;
                        if is_sel {
                            selected_visual_idx = Some(visual_idx);
                        }
                        let prefix = if is_sel { "▶ " } else { "  " };
                        let style = if is_sel {
                            Style::default().fg(t.accent()).add_modifier(Modifier::BOLD)
                        } else {
                            Style::default().fg(t.accent())
                        };
                        list_items.push(ListItem::new(Span::styled(
                            format!("{prefix}⚙ Manage Endpoints"),
                            style,
                        )));
                        visual_to_selectable.push(Some(*selectable_idx));
                    }
                }
            }

            let list = List::new(list_items).style(modal_surface_style(t));
            let mut list_state = ListState::default().with_selected(selected_visual_idx);
            f.render_stateful_widget(list, mp_chunks[2], &mut list_state);

            // Record click/hover regions only for selectable rows
            let mp_offset = list_state.offset();
            let max_vis = mp_chunks[2].height as usize;
            state.click_regions.modal_list_rows.clear();
            for vis in 0..max_vis {
                let row_idx = mp_offset + vis;
                if let Some(Some(sel_idx)) = visual_to_selectable.get(row_idx) {
                    state.click_regions.modal_list_rows.push((
                        Rect::new(
                            mp_chunks[2].x,
                            mp_chunks[2].y + vis as u16,
                            mp_chunks[2].width,
                            1,
                        ),
                        *sel_idx,
                    ));
                }
            }
        }
        OverlayModal::Settings { cursor } => {
            let popup = centered_rect(if compact { 90 } else { 60 }, 45, area);
            f.render_widget(Clear, popup);
            let opts = [
                "Permission Mode: read-only",
                "Permission Mode: supervised",
                "Permission Mode: autonomous",
                "Toggle Theme (Dark / Light)",
                "Manage Endpoints (/endpoints)",
            ];
            let items: Vec<ListItem> = opts
                .iter()
                .enumerate()
                .map(|(i, label)| {
                    let prefix = if i == *cursor { "▶ " } else { "  " };
                    ListItem::new(format!("{prefix}{label}"))
                })
                .collect();
            let list = List::new(items).style(modal_surface_style(t)).block(
                Block::default()
                    .title(" Settings (Enter=Apply, Esc=Close) ")
                    .borders(Borders::ALL)
                    .border_style(Style::default().fg(t.accent()))
                    .style(modal_surface_style(t)),
            );
            let inner = Rect::new(
                popup.x.saturating_add(1),
                popup.y.saturating_add(1),
                popup.width.saturating_sub(2),
                popup.height.saturating_sub(2),
            );
            f.render_widget(list, popup);
            record_list_rows(state, inner, opts.len(), 0);
        }
        OverlayModal::Sessions { cursor } => {
            let popup = centered_rect(if compact { 92 } else { 74 }, 62, area);
            f.render_widget(Clear, popup);
            let outer = Block::default()
                .title(" Sessions (Enter=Resume, e=Export, k/Del=Delete…, p=Prune stale, d=IDs, Esc=Close) ")
                .borders(Borders::ALL)
                .border_style(Style::default().fg(t.accent()))
                .style(modal_surface_style(t));
            let content = outer.inner(popup);
            f.render_widget(outer, popup);

            let chunks = Layout::default()
                .direction(Direction::Vertical)
                .constraints([Constraint::Min(3), Constraint::Length(4)])
                .split(content);
            let list_area = chunks[0];
            let detail_area = chunks[1];

            let (items, selected, sel_row): (
                Vec<ListItem>,
                Option<usize>,
                Option<&super::state::SessionRow>,
            ) =
                if state.available_sessions.is_empty() {
                    (
                        vec![ListItem::new("  (no saved sessions in .champ/sessions)")],
                        None,
                        None,
                    )
                } else {
                    let sel = (*cursor).min(state.available_sessions.len().saturating_sub(1));
                    let rows = state
                        .available_sessions
                        .iter()
                        .map(|row| {
                            let label = if state.show_technical_details {
                                let stale_tag = if row.stale { " [stale]" } else { "" };
                                format!("{} · {} msgs{stale_tag}", row.id, row.messages)
                            } else {
                                row.label.clone()
                            };
                            ListItem::new(label)
                        })
                        .collect();
                    (rows, Some(sel), state.available_sessions.get(sel))
                };
            let list = List::new(items)
                .style(modal_surface_style(t))
                .highlight_symbol("▶ ")
                .highlight_style(
                    Style::default()
                        .fg(super::theme::ThemeTokens::for_theme(t).accent)
                        .bg(super::theme::ThemeTokens::for_theme(t).selected_bg)
                        .add_modifier(Modifier::BOLD),
                );
            let mut list_state = ListState::default().with_selected(selected);
            let sess_count = state.available_sessions.len();
            f.render_stateful_widget(list, list_area, &mut list_state);
            let sess_offset = list_state.offset();
            let detail_text = if let Some(row) = sel_row {
                let started = row
                    .created_at
                    .map(crate::session::format_last_activity_ist)
                    .unwrap_or_else(|| "unknown".into());
                let last_used = crate::session::format_last_activity_ist(row.last_activity_at);
                let model = row.model.as_deref().unwrap_or("default");
                let stale_note = if row.stale { "  ·  stale (>7d)" } else { "" };
                let id_line = if state.show_technical_details {
                    format!("ID: {}  ·  {}", row.id, row.path.display())
                } else {
                    format!("ID: {}", row.id)
                };
                format!(
                    "Started: {started}  ·  Last used: {last_used}\nModel: {model}  ·  Checkpoints: {}{stale_note}\n{id_line}",
                    row.checkpoints
                )
            } else {
                "No session selected.".to_string()
            };
            if sess_count > 0 {
                record_list_rows(state, list_area, sess_count, sess_offset);
            }
            let detail = Paragraph::new(detail_text)
                .wrap(Wrap { trim: true })
                .style(Style::default().fg(t.muted()))
                .block(
                    Block::default()
                        .borders(Borders::TOP)
                        .border_style(Style::default().fg(t.border())),
                );
            f.render_widget(detail, detail_area);
        }
        OverlayModal::ConfirmPruneStaleSessions { count, .. } => {
            let popup = centered_rect(if compact { 88 } else { 55 }, 24, area);
            f.render_widget(Clear, popup);
            let prompt = format!(
                "Delete {count} stale session(s) unused for over 7 days?\nThis cannot be undone.\n\nEnter = Delete All Stale    Esc = Cancel"
            );
            let widget = Paragraph::new(prompt).wrap(Wrap { trim: true }).block(
                Block::default()
                    .title(" Confirm Prune Stale Sessions ")
                    .borders(Borders::ALL)
                    .border_style(Style::default().fg(t.err()))
                    .style(modal_surface_style(t)),
            );
            f.render_widget(widget, popup);
        }
        OverlayModal::ConfirmSessionDelete { row, .. } => {
            let popup = centered_rect(if compact { 88 } else { 55 }, 24, area);
            f.render_widget(Clear, popup);
            let prompt = format!(
                "Delete session '{}'?\nThis cannot be undone.\n\nEnter = Delete    Esc = Cancel",
                row.id
            );
            let widget = Paragraph::new(prompt).wrap(Wrap { trim: true }).block(
                Block::default()
                    .title(" Confirm Session Deletion ")
                    .borders(Borders::ALL)
                    .border_style(Style::default().fg(t.err()))
                    .style(modal_surface_style(t)),
            );
            f.render_widget(widget, popup);
        }
        OverlayModal::Integrations => {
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
        OverlayModal::Plan => {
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
        OverlayModal::Details => {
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
        OverlayModal::Jobs { cursor } => {
            let popup = centered_rect(if compact { 92 } else { 70 }, 55, area);
            f.render_widget(Clear, popup);
            let rows = job_rows(&state.workspace);
            let (items, selected): (Vec<ListItem>, Option<usize>) = if rows.is_empty() {
                (
                    vec![ListItem::new("  No background jobs (.champ/jobs).")],
                    None,
                )
            } else {
                let sel = (*cursor).min(rows.len().saturating_sub(1));
                let list_items = rows.into_iter().map(ListItem::new).collect();
                (list_items, Some(sel))
            };
            let list = List::new(items)
                .style(modal_surface_style(t))
                .highlight_symbol("▶ ")
                .highlight_style(
                    Style::default()
                        .fg(super::theme::ThemeTokens::for_theme(t).accent)
                        .bg(super::theme::ThemeTokens::for_theme(t).selected_bg)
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
        OverlayModal::Doctor => {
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
        OverlayModal::Logs => {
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
        OverlayModal::Policy => {
            let popup = centered_rect(if compact { 92 } else { 70 }, 55, area);
            f.render_widget(Clear, popup);
            let (code, text, _) = crate::policy_cmd::run_policy(&state.workspace, false);
            let warn_block =
                match crate::policy_cmd::load_policy_layers_struct(&state.workspace, None) {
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
        OverlayModal::RoutingExplain => {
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
        OverlayModal::Onboarding(ob) => {
            let popup = centered_rect(if compact { 92 } else { 74 }, 64, area);
            f.render_widget(Clear, popup);
            let outer = Block::default()
                .title(" Onboard LLM Endpoint ")
                .borders(Borders::ALL)
                .border_style(Style::default().fg(t.accent()))
                .style(modal_surface_style(t));
            let inner = outer.inner(popup);
            f.render_widget(outer, popup);

            let caret = blink_caret(state.tick);
            match &ob.step {
                super::state::OnboardingStep::EnterUrl => {
                    let cur = ob.url_cursor.min(ob.url_input.len());
                    let cur = if ob.url_input.is_char_boundary(cur) {
                        cur
                    } else {
                        ob.url_input.len()
                    };
                    let (before, after) = ob.url_input.split_at(cur);
                    let mut lines = vec![
                        Line::from(Span::styled(
                            "Step 1/3 — Endpoint URL",
                            Style::default().fg(t.accent()).add_modifier(Modifier::BOLD),
                        )),
                        Line::from(Span::styled(
                            "Enter=Probe · Esc=Close",
                            Style::default().fg(t.muted()),
                        )),
                        Line::from(""),
                        Line::from(vec![
                            Span::styled(
                                "> ",
                                Style::default().fg(t.accent()).add_modifier(Modifier::BOLD),
                            ),
                            Span::styled(before.to_string(), Style::default().fg(t.fg())),
                            Span::styled(caret, Style::default().fg(t.accent())),
                            Span::styled(after.to_string(), Style::default().fg(t.fg())),
                        ]),
                        Line::from(""),
                        Line::from(Span::styled(
                            "Recommended (local-first):",
                            Style::default().fg(t.fg()).add_modifier(Modifier::BOLD),
                        )),
                        Line::from(Span::styled(
                            "  • Ollama:              http://127.0.0.1:11434",
                            Style::default().fg(t.muted()),
                        )),
                        Line::from(Span::styled(
                            "  • OpenAI-compatible:   http://127.0.0.1:8080/v1 (llama.cpp, vLLM, LM Studio)",
                            Style::default().fg(t.muted()),
                        )),
                        Line::from(Span::styled(
                            "Advanced: paste any HTTPS cloud API URL (Anthropic, OpenAI, Gemini, etc.)",
                            Style::default().fg(t.muted()),
                        )),
                    ];
                    if let Some(banner) = &ob.error_banner {
                        lines.push(Line::from(""));
                        lines.push(Line::from(Span::styled(
                            format!("⚠ {banner}"),
                            Style::default().fg(t.err()),
                        )));
                    }
                    f.render_widget(
                        Paragraph::new(lines)
                            .wrap(Wrap { trim: false })
                            .style(modal_surface_style(t)),
                        inner,
                    );
                    if inner.width > 2 && inner.height > 3 {
                        let cx = inner
                            .x
                            .saturating_add(2 + Line::raw(before).width() as u16)
                            .min(inner.right().saturating_sub(1));
                        let cy = inner
                            .y
                            .saturating_add(3)
                            .min(inner.bottom().saturating_sub(1));
                        f.set_cursor_position((cx, cy));
                    }
                }
                super::state::OnboardingStep::Probing { url } => {
                    let lines = vec![
                        Line::from(Span::styled(
                            format!("Probing {url} (/v1/models, /api/tags)…"),
                            Style::default().fg(t.accent()),
                        )),
                        Line::from(Span::styled(
                            "Press Esc to cancel.",
                            Style::default().fg(t.muted()),
                        )),
                    ];
                    f.render_widget(
                        Paragraph::new(lines)
                            .wrap(Wrap { trim: false })
                            .style(modal_surface_style(t)),
                        inner,
                    );
                }
                super::state::OnboardingStep::EnterAuth {
                    url,
                    protocol,
                    error,
                } => {
                    let cur = ob.auth_cursor.min(ob.auth_input.len());
                    let cur = if ob.auth_input.is_char_boundary(cur) {
                        cur
                    } else {
                        ob.auth_input.len()
                    };
                    let mut input_spans = vec![Span::styled(
                        "> ",
                        Style::default().fg(t.accent()).add_modifier(Modifier::BOLD),
                    )];
                    let typed_w: u16 = if ob.auth_input.is_empty() {
                        input_spans.push(Span::styled(caret, Style::default().fg(t.accent())));
                        input_spans.push(Span::styled(
                            format!("({})", ob.auth_env_hint),
                            Style::default().fg(t.muted()),
                        ));
                        0
                    } else if ob.auth_input.trim_start().starts_with("env:") {
                        let (before, after) = ob.auth_input.split_at(cur);
                        input_spans.push(Span::styled(
                            before.to_string(),
                            Style::default().fg(t.fg()),
                        ));
                        input_spans.push(Span::styled(caret, Style::default().fg(t.accent())));
                        input_spans
                            .push(Span::styled(after.to_string(), Style::default().fg(t.fg())));
                        Line::raw(before).width() as u16
                    } else {
                        let before_n = ob.auth_input[..cur].chars().count();
                        let after_n = ob.auth_input[cur..].chars().count();
                        input_spans.push(Span::styled(
                            "•".repeat(before_n),
                            Style::default().fg(t.fg()),
                        ));
                        input_spans.push(Span::styled(caret, Style::default().fg(t.accent())));
                        input_spans.push(Span::styled(
                            "•".repeat(after_n),
                            Style::default().fg(t.fg()),
                        ));
                        before_n as u16
                    };
                    let mut lines = vec![
                        Line::from(Span::styled(
                            format!("Step 2/3 — Authentication ({protocol} · {url})"),
                            Style::default().fg(t.accent()).add_modifier(Modifier::BOLD),
                        )),
                        Line::from(Span::styled(
                            "Enter raw API key (stored in OS Keyring) or env:VAR_NAME (Enter=Verify, Esc=Close):",
                            Style::default().fg(t.muted()),
                        )),
                        Line::from(""),
                        Line::from(input_spans),
                    ];
                    if crate::provider_cmd::is_plain_http_public_url(url) {
                        lines.push(Line::from(""));
                        lines.push(Line::from(Span::styled(
                            "⚠ Plain HTTP endpoint — avoid sending production keys unless over a trusted network/proxy.",
                            Style::default().fg(t.warn()),
                        )));
                    }
                    if let Some(err_msg) = error {
                        lines.push(Line::from(""));
                        lines.push(Line::from(Span::styled(
                            err_msg.clone(),
                            Style::default().fg(t.warn()),
                        )));
                    }
                    if let Some(banner) = &ob.error_banner {
                        lines.push(Line::from(""));
                        lines.push(Line::from(Span::styled(
                            format!("⚠ {banner}"),
                            Style::default().fg(t.err()),
                        )));
                    }
                    f.render_widget(
                        Paragraph::new(lines)
                            .wrap(Wrap { trim: false })
                            .style(modal_surface_style(t)),
                        inner,
                    );
                    if inner.width > 2 && inner.height > 3 {
                        let cx = inner
                            .x
                            .saturating_add(2 + typed_w)
                            .min(inner.right().saturating_sub(1));
                        let cy = inner
                            .y
                            .saturating_add(3)
                            .min(inner.bottom().saturating_sub(1));
                        f.set_cursor_position((cx, cy));
                    }
                }
                super::state::OnboardingStep::SelectModel {
                    url,
                    protocol,
                    models,
                    cursor,
                    ..
                } => {
                    let banner_h = if ob.error_banner.is_some() { 2 } else { 0 };
                    let ob_chunks = Layout::default()
                        .direction(Direction::Vertical)
                        .constraints([
                            Constraint::Length(3),
                            Constraint::Min(1),
                            Constraint::Length(banner_h),
                        ])
                        .split(inner);
                    let header = Paragraph::new(vec![
                        Line::from(Span::styled(
                            format!("Step 3/3 — Select Model ({protocol} · {url})"),
                            Style::default().fg(t.accent()).add_modifier(Modifier::BOLD),
                        )),
                        Line::from(Span::styled(
                            "Hover/↑/↓ + Click/Enter to save & switch · y/c or Drag=Copy · Esc=Close",
                            Style::default().fg(t.muted()),
                        )),
                    ])
                    .style(modal_surface_style(t));
                    f.render_widget(header, ob_chunks[0]);

                    let best_chat = models
                        .iter()
                        .find(|m| !m.is_auto && !m.embed_only && m.caps.iter().any(|c| c == "chat"))
                        .map(|m| m.id.as_str())
                        .unwrap_or("best");
                    let items: Vec<ListItem> = models
                        .iter()
                        .enumerate()
                        .map(|(i, m)| {
                            let sel = if i == *cursor { "▶ " } else { "  " };
                            let label = if m.is_auto {
                                format!(
                                    "Auto Mode (recommended — {})",
                                    format_model_display_name(best_chat)
                                )
                            } else {
                                format_model_display_name(&m.id)
                            };
                            let badges = m
                                .caps
                                .iter()
                                .map(|c| format!("[{c}]"))
                                .collect::<Vec<_>>()
                                .join(" ");
                            let suffix = if m.embed_only {
                                " (embed-only — not for chat)"
                            } else {
                                ""
                            };
                            let style = if i == *cursor {
                                Style::default().fg(t.accent()).add_modifier(Modifier::BOLD)
                            } else if m.embed_only {
                                Style::default().fg(t.muted())
                            } else {
                                Style::default().fg(t.fg())
                            };
                            ListItem::new(Span::styled(
                                format!("{sel}{label} {badges}{suffix}"),
                                style,
                            ))
                        })
                        .collect();
                    let sel_idx = if models.is_empty() {
                        None
                    } else {
                        Some((*cursor).min(models.len().saturating_sub(1)))
                    };
                    let model_count = models.len();
                    let list = List::new(items).style(modal_surface_style(t));
                    let mut list_state = ListState::default().with_selected(sel_idx);
                    f.render_stateful_widget(list, ob_chunks[1], &mut list_state);
                    let ob_offset = list_state.offset();
                    if let Some(banner) = &ob.error_banner {
                        f.render_widget(
                            Paragraph::new(Line::from(Span::styled(
                                format!("⚠ {banner}"),
                                Style::default().fg(t.err()),
                            )))
                            .wrap(Wrap { trim: false })
                            .style(modal_surface_style(t)),
                            ob_chunks[2],
                        );
                    }
                    if model_count > 0 {
                        record_list_rows(state, ob_chunks[1], model_count, ob_offset);
                    }
                }
                super::state::OnboardingStep::Saving => {
                    let lines = vec![Line::from(Span::styled(
                        "Saving endpoint & switching active model…",
                        Style::default().fg(t.accent()),
                    ))];
                    f.render_widget(Paragraph::new(lines).style(modal_surface_style(t)), inner);
                }
            }
        }
        OverlayModal::Endpoints(mode) => {
            let popup = centered_rect(if compact { 94 } else { 82 }, 64, area);
            f.render_widget(Clear, popup);
            let caret = blink_caret(state.tick);
            match mode.as_ref() {
                EndpointModalMode::List { cursor } => {
                    let outer = Block::default()
                        .title(
                            " Endpoints (Enter/e=Edit, m=Models, p=Test, t=Toggle, d=Delete, n=New, Esc=Close) ",
                        )
                        .borders(Borders::ALL)
                        .border_style(Style::default().fg(t.accent()))
                        .style(modal_surface_style(t));
                    let inner = outer.inner(popup);
                    f.render_widget(outer, popup);

                    let ep_chunks = Layout::default()
                        .direction(Direction::Vertical)
                        .constraints([Constraint::Min(1), Constraint::Length(2)])
                        .split(inner);

                    let items: Vec<ListItem> = if state.available_endpoints.is_empty() {
                        vec![ListItem::new(
                            "  No endpoints configured. Press n to add Ollama or OpenAI-compatible (advanced cloud APIs also supported).",
                        )]
                    } else {
                        state
                            .available_endpoints
                            .iter()
                            .enumerate()
                            .map(|(i, ep)| {
                                let prefix = if i == *cursor { "▶ " } else { "  " };
                                let health = if !ep.enabled {
                                    EndpointHealthStatus::Disabled
                                } else {
                                    state
                                        .endpoint_health
                                        .get(&ep.id)
                                        .cloned()
                                        .unwrap_or(EndpointHealthStatus::Unknown)
                                };
                                let name_style = if i == *cursor {
                                    Style::default().fg(t.accent()).add_modifier(Modifier::BOLD)
                                } else {
                                    Style::default().fg(t.fg())
                                };
                                let id_part = if state.show_technical_details && ep.name != ep.id {
                                    format!(" ({})", ep.id)
                                } else {
                                    String::new()
                                };
                                ListItem::new(Line::from(vec![
                                    Span::styled(
                                        format!("{prefix}{}{id_part}  ", ep.name),
                                        name_style,
                                    ),
                                    Span::styled(health.badge(), health_style(t, &health)),
                                    Span::styled(
                                        format!(
                                            " · {} · cred:{} · {} models · {}",
                                            ep.provider,
                                            ep.credential_label,
                                            ep.model_count,
                                            truncate_chars(&ep.base_url, 32),
                                        ),
                                        Style::default().fg(t.muted()),
                                    ),
                                ]))
                            })
                            .collect()
                    };
                    let cur = *cursor;
                    let sel = if state.available_endpoints.is_empty() {
                        None
                    } else {
                        Some(cur.min(state.available_endpoints.len().saturating_sub(1)))
                    };
                    let list = List::new(items).style(modal_surface_style(t));
                    let mut list_state = ListState::default().with_selected(sel);
                    let ep_count = state.available_endpoints.len();
                    f.render_stateful_widget(list, ep_chunks[0], &mut list_state);
                    let ep_offset = list_state.offset();
                    if ep_count > 0 {
                        record_list_rows(state, ep_chunks[0], ep_count, ep_offset);
                    }

                    // Footer showing live health detail for selected endpoint
                    let footer_line = if let Some(ep) = state.available_endpoints.get(cur) {
                        let health = if !ep.enabled {
                            EndpointHealthStatus::Disabled
                        } else if ep.model_count == 0 {
                            EndpointHealthStatus::NoModel
                        } else {
                            state
                                .endpoint_health
                                .get(&ep.id)
                                .cloned()
                                .unwrap_or(EndpointHealthStatus::Unknown)
                        };
                        if health.detail().is_some() {
                            Line::from(Span::styled(
                                format!(
                                    "⚠ {}: {} — {}",
                                    ep.name,
                                    truncate_chars(&health.explanation(), 64),
                                    health.next_action(),
                                ),
                                Style::default().fg(t.err()),
                            ))
                        } else {
                            Line::from(Span::styled(
                                format!("{} {}", health.explanation(), health.next_action()),
                                Style::default().fg(t.muted()),
                            ))
                        }
                    } else {
                        let empty = EndpointHealthStatus::Empty;
                        Line::from(Span::styled(
                            format!("{} {}", empty.explanation(), empty.next_action()),
                            Style::default().fg(t.muted()),
                        ))
                    };
                    f.render_widget(
                        Paragraph::new(footer_line)
                            .wrap(Wrap { trim: false })
                            .style(modal_surface_style(t)),
                        ep_chunks[1],
                    );
                }
                EndpointModalMode::Edit {
                    id,
                    field,
                    name,
                    base_url,
                    enabled,
                    credential,
                    clear_credential,
                    error,
                } => {
                    let field_style = |idx: usize| {
                        if *field == idx {
                            Style::default().fg(t.accent()).add_modifier(Modifier::BOLD)
                        } else {
                            Style::default().fg(t.fg())
                        }
                    };
                    let marker = |idx: usize| if *field == idx { "▶ " } else { "  " };
                    let render_editor_spans =
                        |label: String,
                         ed: &super::text_editor::SingleLineEditor,
                         idx: usize,
                         placeholder: Option<&str>| {
                            let mut spans = vec![Span::styled(label, field_style(idx))];
                            if ed.is_empty() {
                                if *field == idx {
                                    spans
                                        .push(Span::styled(caret, Style::default().fg(t.accent())));
                                }
                                if let Some(ph) = placeholder {
                                    spans.push(Span::styled(
                                        ph.to_string(),
                                        Style::default().fg(t.muted()),
                                    ));
                                }
                                return (Line::from(spans), 0u16);
                            }
                            let parts = ed.display_parts();
                            spans.push(Span::styled(parts.before, field_style(idx)));
                            if !parts.selected.is_empty() {
                                spans.push(Span::styled(
                                    parts.selected,
                                    Style::default().bg(t.accent()).fg(t.bg()),
                                ));
                            } else if *field == idx {
                                spans.push(Span::styled(caret, Style::default().fg(t.accent())));
                            }
                            spans.push(Span::styled(parts.after, field_style(idx)));
                            (Line::from(spans), parts.cursor_col)
                        };
                    let (name_line, name_col) = render_editor_spans(
                        format!("{}Name:             ", marker(0)),
                        name,
                        0,
                        None,
                    );
                    let (url_line, url_col) = render_editor_spans(
                        format!("{}Base URL:         ", marker(1)),
                        base_url,
                        1,
                        None,
                    );
                    let (cred_line, cred_col) = render_editor_spans(
                        format!("{}Credential:       ", marker(3)),
                        credential,
                        3,
                        Some("(unchanged — type key or env:VAR)"),
                    );
                    let mut lines = vec![
                        Line::from(Span::styled(
                            format!("Editing endpoint: {id}"),
                            Style::default().fg(t.muted()),
                        )),
                        Line::from(""),
                        name_line,
                        url_line,
                        Line::from(Span::styled(
                            format!(
                                "{}Enabled:          [{}]",
                                marker(2),
                                if *enabled { "x" } else { " " }
                            ),
                            field_style(2),
                        )),
                        cred_line,
                        Line::from(Span::styled(
                            format!(
                                "{}Clear Credential: [{}]",
                                marker(4),
                                if *clear_credential { "x" } else { " " }
                            ),
                            field_style(4),
                        )),
                        Line::from(""),
                        Line::from(Span::styled(
                            "Tab/↑/↓=Field · Left/Right/Home/End/Ctrl+A · Space=Toggle · Enter=Save · Esc=Back",
                            Style::default().fg(t.muted()),
                        )),
                    ];
                    if let Some(err) = error {
                        lines.push(Line::from(""));
                        lines.push(Line::from(Span::styled(
                            format!("Error: {err}"),
                            Style::default().fg(t.err()),
                        )));
                    }
                    let outer = Block::default()
                        .title(" Edit Endpoint ")
                        .borders(Borders::ALL)
                        .border_style(Style::default().fg(t.accent()))
                        .style(modal_surface_style(t));
                    let inner = outer.inner(popup);
                    f.render_widget(outer, popup);
                    f.render_widget(
                        Paragraph::new(lines)
                            .wrap(Wrap { trim: false })
                            .style(modal_surface_style(t)),
                        inner,
                    );
                    if inner.width > 20 && inner.height > 6 {
                        let cursor_pos_opt = match *field {
                            0 => Some((20 + name_col, 2u16)),
                            1 => Some((20 + url_col, 3u16)),
                            3 => Some((20 + cred_col, 5u16)),
                            _ => None,
                        };
                        if let Some((col_off, row_off)) = cursor_pos_opt {
                            let cx = inner
                                .x
                                .saturating_add(col_off)
                                .min(inner.right().saturating_sub(1));
                            let cy = inner
                                .y
                                .saturating_add(row_off)
                                .min(inner.bottom().saturating_sub(1));
                            f.set_cursor_position((cx, cy));
                        }
                    }
                }
                EndpointModalMode::Models {
                    endpoint_id,
                    endpoint_name,
                    cursor,
                    models,
                    filter,
                    searching,
                    edit_mode,
                    notice,
                    error,
                } => {
                    use super::state::{filter_endpoint_models, EndpointModelEditMode};
                    let outer = Block::default()
                        .title(format!(" Models — {endpoint_name} ({endpoint_id}) "))
                        .borders(Borders::ALL)
                        .border_style(Style::default().fg(t.accent()))
                        .style(modal_surface_style(t));
                    let inner = outer.inner(popup);
                    f.render_widget(outer, popup);

                    let visible = filter_endpoint_models(models, filter);
                    let clamped_cursor = (*cursor).min(visible.len().saturating_sub(1));
                    let items: Vec<ListItem> = if visible.is_empty() && !filter.is_empty() {
                        vec![ListItem::new(format!(
                            "  No models matching '{filter}'. Press Esc to clear filter."
                        ))]
                    } else if visible.is_empty() {
                        vec![ListItem::new(
                            "  No models in catalogue yet. Press a to add a model.",
                        )]
                    } else {
                        visible
                            .iter()
                            .enumerate()
                            .map(|(i, m)| {
                                let prefix = if i == clamped_cursor { "▶ " } else { "  " };
                                let active_tag = if m.is_active { " [active]" } else { "" };
                                let caps = if m.caps.is_empty() {
                                    String::new()
                                } else {
                                    format!(
                                        " {}",
                                        m.caps
                                            .iter()
                                            .map(|c| format!("[{c}]"))
                                            .collect::<Vec<_>>()
                                            .join(" ")
                                    )
                                };
                                let ctx_tag = m
                                    .context_window
                                    .map(|n| format!(" [ctx={n}]"))
                                    .unwrap_or_default();
                                let style = if i == clamped_cursor {
                                    Style::default().fg(t.accent()).add_modifier(Modifier::BOLD)
                                } else if m.is_active {
                                    Style::default().fg(t.ok())
                                } else {
                                    Style::default().fg(t.fg())
                                };
                                ListItem::new(Span::styled(
                                    format!("{prefix}{}{active_tag}{ctx_tag}{caps}", m.id),
                                    style,
                                ))
                            })
                            .collect()
                    };
                    let sel = if visible.is_empty() {
                        None
                    } else {
                        Some(clamped_cursor)
                    };

                    let mut footer_lines = Vec::new();
                    if *searching {
                        footer_lines.push(Line::from(vec![
                            Span::styled("Search models: ", Style::default().fg(t.accent())),
                            Span::styled(filter.as_str(), Style::default().fg(t.fg())),
                            Span::styled(caret, Style::default().fg(t.accent())),
                        ]));
                        footer_lines.push(Line::from(Span::styled(
                            "Enter=Apply Filter · Esc=Clear",
                            Style::default().fg(t.muted()),
                        )));
                    } else {
                        if !filter.is_empty() {
                            footer_lines.push(Line::from(Span::styled(
                                format!("Filter: {filter} (Esc to clear)"),
                                Style::default().fg(t.accent()),
                            )));
                        }
                        match edit_mode {
                            EndpointModelEditMode::None => {
                                footer_lines.push(Line::from(Span::styled(
                                    "/=Search · a=Add · e=Rename · c=Caps · w=Ctx · v=Verify · s=Active · d=Remove · Esc=Back",
                                    Style::default().fg(t.muted()),
                                )));
                            }
                            EndpointModelEditMode::Add { input } => {
                                let parts = input.display_parts();
                                footer_lines.push(Line::from(vec![
                                    Span::styled("Add model ID: ", Style::default().fg(t.accent())),
                                    Span::styled(parts.before, Style::default().fg(t.fg())),
                                    Span::styled(caret, Style::default().fg(t.accent())),
                                    Span::styled(parts.after, Style::default().fg(t.fg())),
                                ]));
                                footer_lines.push(Line::from(Span::styled(
                                    "Enter=Save & Verify · Esc=Cancel",
                                    Style::default().fg(t.muted()),
                                )));
                            }
                            EndpointModelEditMode::Rename { old_id, input } => {
                                let parts = input.display_parts();
                                footer_lines.push(Line::from(vec![
                                    Span::styled(
                                        format!("Rename '{old_id}' → "),
                                        Style::default().fg(t.accent()),
                                    ),
                                    Span::styled(parts.before, Style::default().fg(t.fg())),
                                    Span::styled(caret, Style::default().fg(t.accent())),
                                    Span::styled(parts.after, Style::default().fg(t.fg())),
                                ]));
                                footer_lines.push(Line::from(Span::styled(
                                    "Enter=Save · Esc=Cancel",
                                    Style::default().fg(t.muted()),
                                )));
                            }
                            EndpointModelEditMode::EditCaps { model_id, input } => {
                                let parts = input.display_parts();
                                footer_lines.push(Line::from(vec![
                                    Span::styled(
                                        format!("Capabilities for '{model_id}' (comma-sep): "),
                                        Style::default().fg(t.accent()),
                                    ),
                                    Span::styled(parts.before, Style::default().fg(t.fg())),
                                    Span::styled(caret, Style::default().fg(t.accent())),
                                    Span::styled(parts.after, Style::default().fg(t.fg())),
                                ]));
                                footer_lines.push(Line::from(Span::styled(
                                    "Enter=Save (e.g. chat, tools, vision) · Esc=Cancel",
                                    Style::default().fg(t.muted()),
                                )));
                            }
                            EndpointModelEditMode::EditContextWindow { model_id, input } => {
                                let parts = input.display_parts();
                                footer_lines.push(Line::from(vec![
                                    Span::styled(
                                        format!("Context window for '{model_id}' (tokens, empty=clear): "),
                                        Style::default().fg(t.accent()),
                                    ),
                                    Span::styled(parts.before, Style::default().fg(t.fg())),
                                    Span::styled(caret, Style::default().fg(t.accent())),
                                    Span::styled(parts.after, Style::default().fg(t.fg())),
                                ]));
                                footer_lines.push(Line::from(Span::styled(
                                    "Enter=Save (e.g. 32768) · Esc=Cancel",
                                    Style::default().fg(t.muted()),
                                )));
                            }
                            EndpointModelEditMode::ConfirmRemove { model_id } => {
                                footer_lines.push(Line::from(Span::styled(
                                    format!("Remove model '{model_id}' from {endpoint_name}? y/Enter=Yes · n/Esc=Cancel"),
                                    Style::default().fg(t.warn()).add_modifier(Modifier::BOLD),
                                )));
                            }
                        }
                    }
                    if let Some(note) = notice {
                        footer_lines.push(Line::from(Span::styled(
                            format!("ℹ {note}"),
                            Style::default().fg(t.warn()),
                        )));
                    }
                    if let Some(err) = error {
                        footer_lines.push(Line::from(Span::styled(
                            format!("⚠ {err}"),
                            Style::default().fg(t.err()),
                        )));
                    }
                    let footer_width = inner.width.max(1) as usize;
                    let wrapped_rows: usize = footer_lines
                        .iter()
                        .map(|l| l.width().max(1).div_ceil(footer_width))
                        .sum();
                    let footer_height = (wrapped_rows as u16)
                        .clamp(2, inner.height.saturating_sub(2).max(2));
                    let chunks = Layout::default()
                        .direction(Direction::Vertical)
                        .constraints([Constraint::Min(1), Constraint::Length(footer_height)])
                        .split(inner);
                    let list = List::new(items).style(modal_surface_style(t));
                    let mut list_state = ListState::default().with_selected(sel);
                    f.render_stateful_widget(list, chunks[0], &mut list_state);
                    f.render_widget(
                        Paragraph::new(footer_lines)
                            .wrap(Wrap { trim: false })
                            .style(modal_surface_style(t)),
                        chunks[1],
                    );
                }
                EndpointModalMode::ConfirmDelete { id, name } => {
                    let lines = vec![
                        Line::from(""),
                        Line::from(Span::styled(
                            format!("Delete endpoint \"{name}\" ({id})?"),
                            Style::default().fg(t.fg()).add_modifier(Modifier::BOLD),
                        )),
                        Line::from(Span::styled(
                            "This removes the endpoint from providers.json, clears its assignments/pool refs, and deletes its keyring secret.",
                            Style::default().fg(t.muted()),
                        )),
                        Line::from(""),
                        Line::from(Span::styled(
                            "y / Enter = Delete   ·   n / Esc = Cancel",
                            Style::default().fg(t.warn()).add_modifier(Modifier::BOLD),
                        )),
                    ];
                    let p = Paragraph::new(lines)
                        .wrap(Wrap { trim: false })
                        .style(Style::default().bg(t.llm_card_bg()).fg(t.fg()))
                        .block(
                            Block::default()
                                .title(" Confirm Delete Endpoint ")
                                .borders(Borders::ALL)
                                .border_style(Style::default().fg(t.err()))
                                .style(modal_surface_style(t)),
                        );
                    f.render_widget(p, popup);
                }
            }
        }
        OverlayModal::ActionPalette { cursor, filter } => {
            let popup = centered_rect(if compact { 92 } else { 70 }, 60, area);
            f.render_widget(Clear, popup);
            let outer = Block::default()
                .title(" Actions (^P · Type to filter, Enter=Run, Esc=Close) ")
                .borders(Borders::ALL)
                .border_style(Style::default().fg(t.accent()))
                .style(Style::default().bg(t.llm_card_bg()).fg(t.fg()));
            let inner = outer.inner(popup);
            f.render_widget(outer, popup);

            let ap_chunks = Layout::default()
                .direction(Direction::Vertical)
                .constraints([Constraint::Length(1), Constraint::Min(1)])
                .split(inner);

            let caret = blink_caret(state.tick);
            let filter_line = if filter.is_empty() {
                Line::from(vec![
                    Span::styled("Filter: ", Style::default().fg(t.muted())),
                    Span::styled(caret, Style::default().fg(t.accent())),
                    Span::styled("(type action name)", Style::default().fg(t.muted())),
                ])
            } else {
                Line::from(vec![
                    Span::styled("Filter: ", Style::default().fg(t.muted())),
                    Span::styled(filter.as_str(), Style::default().fg(t.fg())),
                    Span::styled(caret, Style::default().fg(t.accent())),
                ])
            };
            f.render_widget(
                Paragraph::new(filter_line).style(modal_surface_style(t)),
                ap_chunks[0],
            );
            if ap_chunks[0].width > 8 && ap_chunks[0].height > 0 {
                let cx = ap_chunks[0]
                    .x
                    .saturating_add(8 + Line::raw(filter.as_str()).width() as u16)
                    .min(ap_chunks[0].right().saturating_sub(1));
                f.set_cursor_position((cx, ap_chunks[0].y));
            }

            let filtered = super::events::filtered_palette_actions(filter);
            let (items, selected): (Vec<ListItem>, Option<usize>) = if filtered.is_empty() {
                (vec![ListItem::new("  (no matching actions)")], None)
            } else {
                let sel = (*cursor).min(filtered.len().saturating_sub(1));
                let rows = filtered
                    .iter()
                    .map(|(_, label)| ListItem::new(format!("  {label}")))
                    .collect();
                (rows, Some(sel))
            };
            let tok = super::theme::ThemeTokens::for_theme(t);
            let list = List::new(items)
                .style(modal_surface_style(t))
                .highlight_symbol("▶ ")
                .highlight_style(
                    Style::default()
                        .fg(tok.accent)
                        .bg(tok.selected_bg)
                        .add_modifier(Modifier::BOLD),
                );
            let mut list_state = ListState::default().with_selected(selected);
            let total_ap = selected.map(|_| filtered.len()).unwrap_or(0);
            f.render_stateful_widget(list, ap_chunks[1], &mut list_state);
            let ap_offset = list_state.offset();
            if total_ap > 0 {
                record_list_rows(state, ap_chunks[1], total_ap, ap_offset);
            }
        }
        OverlayModal::KeybindingsHelp => {}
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
