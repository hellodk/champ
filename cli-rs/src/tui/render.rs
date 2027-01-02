//! Ratatui rendering for main layout, context rail, autocomplete, and overlay modals.

use std::collections::VecDeque;

use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, List, ListItem, ListState, Paragraph, Wrap};
use ratatui::Frame;

use super::approval_ui;
use super::modals::{centered_rect, draw_overlay_modal, modal_surface_style};
use super::state::{truncate_chars, OverlayModal, TuiState};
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
        let popup = centered_rect(if compact { 92 } else { 76 }, 65, area);
        f.render_widget(Clear, popup);
        let inner_w = popup.width.saturating_sub(2).max(16);
        let (body_lines, hint_line) = approval_ui::approval_body_and_hint_for_theme(
            &pending.request,
            &state.mode_label,
            inner_w as usize,
            t,
        );
        let high_risk = approval_ui::is_high_risk_approval(&pending.request);
        let approval_border = if state.mode_label == "read-only" || high_risk {
            t.err()
        } else {
            t.warn()
        };
        let total_rows = wrapped_line_count(&body_lines, inner_w);
        let inner_h = popup.height.saturating_sub(2) as usize;
        let hint_h = if inner_h >= 4 { 2usize } else { 1usize };
        let body_viewport_h = inner_h.saturating_sub(hint_h).max(1);
        let max_scroll = total_rows.saturating_sub(body_viewport_h);
        let clamped_scroll = state.approval_scroll.min(max_scroll);
        state.approval_scroll = clamped_scroll;

        let title = if max_scroll > 0 {
            format!(
                " Approval Required (↑/↓ scroll {}/{}) ",
                clamped_scroll + 1,
                max_scroll + 1
            )
        } else if high_risk {
            " Approval Required — High-Risk ".to_string()
        } else {
            " Approval Required ".to_string()
        };
        let block = Block::default()
            .title(title)
            .borders(Borders::ALL)
            .border_style(Style::default().fg(approval_border))
            .style(modal_surface_style(t));
        let inner = block.inner(popup);
        f.render_widget(block, popup);

        let sections = Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Min(1),
                Constraint::Length(hint_h as u16),
            ])
            .split(inner);

        let body = Paragraph::new(body_lines)
            .style(modal_surface_style(t))
            .scroll((clamped_scroll.min(u16::MAX as usize) as u16, 0))
            .wrap(Wrap { trim: false });
        f.render_widget(body, sections[0]);

        let footer_lines = if hint_h >= 2 {
            vec![Line::from(""), hint_line]
        } else {
            vec![hint_line]
        };
        let footer = Paragraph::new(footer_lines)
            .style(modal_surface_style(t))
            .wrap(Wrap { trim: false });
        f.render_widget(footer, sections[1]);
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

