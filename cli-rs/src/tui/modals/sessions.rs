//! Session list and session-confirmation overlay modals.

use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::widgets::{Block, Borders, Clear, List, ListItem, ListState, Paragraph, Wrap};
use ratatui::Frame;

use super::super::state::{SessionRow, TuiState, TuiTheme};
use super::{centered_rect, modal_surface_style, record_list_rows};

pub(super) fn draw_sessions(
    f: &mut Frame,
    state: &mut TuiState,
    t: TuiTheme,
    compact: bool,
    area: Rect,
    cursor: usize,
) {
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

    let (items, selected, sel_row): (Vec<ListItem>, Option<usize>, Option<&SessionRow>) =
        if state.available_sessions.is_empty() {
            (
                vec![ListItem::new("  (no saved sessions in .champ/sessions)")],
                None,
                None,
            )
        } else {
            let sel = cursor.min(state.available_sessions.len().saturating_sub(1));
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
                .fg(super::super::theme::ThemeTokens::for_theme(t).accent)
                .bg(super::super::theme::ThemeTokens::for_theme(t).selected_bg)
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

pub(super) fn draw_confirm_prune_stale_sessions(
    f: &mut Frame,
    t: TuiTheme,
    compact: bool,
    area: Rect,
    count: usize,
) {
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

pub(super) fn draw_confirm_session_delete(
    f: &mut Frame,
    t: TuiTheme,
    compact: bool,
    area: Rect,
    session_id: &str,
) {
    let popup = centered_rect(if compact { 88 } else { 55 }, 24, area);
    f.render_widget(Clear, popup);
    let prompt = format!(
        "Delete session '{session_id}'?\nThis cannot be undone.\n\nEnter = Delete    Esc = Cancel"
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
