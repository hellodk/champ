//! Picker overlay modals: ModelPicker, Settings, and ActionPalette.

use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, List, ListItem, ListState, Paragraph};
use ratatui::Frame;

use super::super::state::{
    format_model_display_name, short_host_from_url, truncate_chars, EndpointHealthStatus,
    ModelPickerRow, TuiState, TuiTheme,
};
use super::{blink_caret, centered_rect, health_style, modal_surface_style, record_list_rows};

pub(super) fn draw_model_picker(
    f: &mut Frame,
    state: &mut TuiState,
    t: TuiTheme,
    compact: bool,
    area: Rect,
    cursor: usize,
    filter: &str,
) {
    let popup = centered_rect(if compact { 94 } else { 76 }, 68, area);
    f.render_widget(Clear, popup);
    let outer = Block::default()
        .title(" Select Model (Type to filter, Enter=Switch, Tab=IDs, Drag=Copy, Esc=Close) ")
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
            Span::styled(filter, Style::default().fg(t.fg())),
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
            .saturating_add(8 + Line::raw(filter).width() as u16)
            .min(mp_chunks[0].right().saturating_sub(1));
        f.set_cursor_position((cx, mp_chunks[0].y));
    }

    let rows = state.grouped_model_picker_rows(filter);
    let total_selectable = state.model_picker_selectable_count(filter);
    let clamped_cursor = cursor.min(total_selectable.saturating_sub(1));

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
                let model_text = truncate_chars(&format!("{prefix}{active}{display_model}"), max_w);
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

pub(super) fn draw_settings(
    f: &mut Frame,
    state: &mut TuiState,
    t: TuiTheme,
    compact: bool,
    area: Rect,
    cursor: usize,
) {
    let popup = centered_rect(if compact { 90 } else { 60 }, 45, area);
    f.render_widget(Clear, popup);
    let opts = [
        "Permission Mode: read-only",
        "Permission Mode: supervised",
        "Permission Mode: autonomous",
        "Theme Picker (^T)",
        "Manage Endpoints (/endpoints)",
    ];
    let items: Vec<ListItem> = opts
        .iter()
        .enumerate()
        .map(|(i, label)| {
            let prefix = if i == cursor { "▶ " } else { "  " };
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

pub(super) fn draw_action_palette(
    f: &mut Frame,
    state: &mut TuiState,
    t: TuiTheme,
    compact: bool,
    area: Rect,
    cursor: usize,
    filter: &str,
) {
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
            Span::styled(filter, Style::default().fg(t.fg())),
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
            .saturating_add(8 + Line::raw(filter).width() as u16)
            .min(ap_chunks[0].right().saturating_sub(1));
        f.set_cursor_position((cx, ap_chunks[0].y));
    }

    let filtered = super::super::events::filtered_palette_actions(filter);
    let (items, selected): (Vec<ListItem>, Option<usize>) = if filtered.is_empty() {
        (vec![ListItem::new("  (no matching actions)")], None)
    } else {
        let sel = cursor.min(filtered.len().saturating_sub(1));
        let rows = filtered
            .iter()
            .map(|(_, label)| ListItem::new(format!("  {label}")))
            .collect();
        (rows, Some(sel))
    };
    let tok = super::super::theme::ThemeTokens::for_theme(t);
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

pub(super) fn draw_theme_picker(
    f: &mut Frame,
    state: &mut TuiState,
    t: TuiTheme,
    compact: bool,
    area: Rect,
    cursor: usize,
    previous: TuiTheme,
) {
    let tok = super::super::theme::ThemeTokens::for_theme(t);
    let desired_w: u16 = if compact {
        area.width.saturating_sub(2).max(24)
    } else {
        56.min(area.width.saturating_sub(4)).max(24)
    };
    let desired_h: u16 = (TuiTheme::ALL.len() as u16 + 2).min(area.height.saturating_sub(2));
    // Anchor near bottom-left so live transcript cards and context rail remain visible while previewing.
    let x = area.x.saturating_add(if compact { 1 } else { 2 });
    let y = area
        .y
        .saturating_add(area.height.saturating_sub(desired_h + 5).max(1));
    let popup = Rect::new(x, y, desired_w, desired_h.min(area.height));
    f.render_widget(Clear, popup);

    let outer = Block::default()
        .title(" Select Theme · Live Preview ")
        .title_bottom(
            Line::from(" ↑/↓ Preview · Enter Apply · Esc Cancel · 1–6 ")
                .style(Style::default().fg(tok.fg_secondary)),
        )
        .borders(Borders::ALL)
        .border_type(ratatui::widgets::BorderType::Rounded)
        .border_style(Style::default().fg(tok.accent))
        .style(modal_surface_style(t));
    let inner = outer.inner(popup);
    f.render_widget(outer, popup);

    let items: Vec<ListItem> = TuiTheme::ALL
        .iter()
        .enumerate()
        .map(|(i, &preset)| {
            let ptok = super::super::theme::ThemeTokens::for_theme(preset);
            let is_sel = i == cursor;
            let row_bg = if is_sel { tok.selected_bg } else { tok.card_bg };
            let prefix = if is_sel { "▸ " } else { "  " };
            let active_mark = if preset == previous { " ✓" } else { "" };
            let name_style = Style::default()
                .fg(if is_sel { tok.accent } else { tok.fg_primary })
                .bg(row_bg)
                .add_modifier(if is_sel {
                    Modifier::BOLD
                } else {
                    Modifier::empty()
                });
            let tag_style = Style::default().fg(tok.fg_secondary).bg(row_bg);
            ListItem::new(Line::from(vec![
                Span::styled(prefix, name_style),
                Span::styled(format!("{} ", i + 1), tag_style),
                Span::styled("●", Style::default().fg(ptok.accent).bg(row_bg)),
                Span::styled("●", Style::default().fg(ptok.success).bg(row_bg)),
                Span::styled("●", Style::default().fg(ptok.sem_read).bg(row_bg)),
                Span::styled("●", Style::default().fg(ptok.sem_write).bg(row_bg)),
                Span::styled("● ", Style::default().fg(ptok.sem_shell).bg(row_bg)),
                Span::styled(format!("{:<16}", preset.label()), name_style),
                Span::styled(format!("{}{active_mark}", preset.tagline()), tag_style),
            ]))
            .style(Style::default().bg(row_bg))
        })
        .collect();

    let list = List::new(items).style(modal_surface_style(t));
    let mut list_state = ListState::default().with_selected(Some(cursor));
    f.render_stateful_widget(list, inner, &mut list_state);
    record_list_rows(state, inner, TuiTheme::ALL.len(), 0);
}
