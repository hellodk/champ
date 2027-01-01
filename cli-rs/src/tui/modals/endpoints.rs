//! Endpoint management overlay modals (list, edit, models, confirm delete).

use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, List, ListItem, ListState, Paragraph, Wrap};
use ratatui::Frame;

use super::super::state::{
    filter_endpoint_models, truncate_chars, EndpointHealthStatus, EndpointModalMode,
    EndpointModelEditMode, TuiState, TuiTheme,
};
use super::{blink_caret, centered_rect, health_style, modal_surface_style, record_list_rows};

pub(super) fn draw_endpoints(
    f: &mut Frame,
    state: &mut TuiState,
    t: TuiTheme,
    compact: bool,
    area: Rect,
    mode: &EndpointModalMode,
) {
    let popup = centered_rect(if compact { 94 } else { 82 }, 64, area);
    f.render_widget(Clear, popup);
    let caret = blink_caret(state.tick);
    match mode {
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
                            Span::styled(format!("{prefix}{}{id_part}  ", ep.name), name_style),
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
                 ed: &super::super::text_editor::SingleLineEditor,
                 idx: usize,
                 placeholder: Option<&str>| {
                    let mut spans = vec![Span::styled(label, field_style(idx))];
                    if ed.is_empty() {
                        if *field == idx {
                            spans.push(Span::styled(caret, Style::default().fg(t.accent())));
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
            let (name_line, name_col) =
                render_editor_spans(format!("{}Name:             ", marker(0)), name, 0, None);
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
                                format!(
                                    "Context window for '{model_id}' (tokens, empty=clear): "
                                ),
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
            let footer_height =
                (wrapped_rows as u16).clamp(2, inner.height.saturating_sub(2).max(2));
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
