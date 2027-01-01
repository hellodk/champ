//! Domain-grouped overlay modal renderers extracted from `tui::render`.

mod endpoints;
mod info;
mod onboarding;
mod pickers;
mod sessions;

use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::Span;
use ratatui::Frame;

use super::state::{EndpointHealthStatus, OverlayModal, TuiState, TuiTheme};

pub(super) fn blink_caret(tick: usize) -> &'static str {
    super::animations::blinking_caret(tick)
}

pub(super) fn health_style(t: TuiTheme, status: &EndpointHealthStatus) -> Style {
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

pub(super) fn modal_surface_style(t: TuiTheme) -> Style {
    Style::default().bg(t.llm_card_bg()).fg(t.fg())
}

pub(super) fn record_list_rows(state: &mut TuiState, inner: Rect, total_rows: usize, offset: usize) {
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

pub(super) fn modal_popup_rect(modal: &OverlayModal, compact: bool, area: Rect) -> Option<Rect> {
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
        OverlayModal::ThemePicker { .. } => {
            let desired_w: u16 = if compact {
                area.width.saturating_sub(2).max(24)
            } else {
                56.min(area.width.saturating_sub(4)).max(24)
            };
            let desired_h: u16 = (TuiTheme::ALL.len() as u16 + 2).min(area.height.saturating_sub(2));
            let x = area.x.saturating_add(if compact { 1 } else { 2 });
            let y = area
                .y
                .saturating_add(area.height.saturating_sub(desired_h + 5).max(1));
            return Some(Rect::new(x, y, desired_w, desired_h.min(area.height)));
        }
    };
    Some(centered_rect(px, py, area))
}

pub(super) fn dim_buffer_scrim(buf: &mut ratatui::buffer::Buffer) {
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

pub(super) fn wrap_plain_text_to_width(text: &str, max_width: usize) -> String {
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

pub(super) fn centered_rect(percent_x: u16, percent_y: u16, r: Rect) -> Rect {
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

pub(crate) fn draw_overlay_modal(f: &mut Frame, state: &mut TuiState, compact: bool, area: Rect) {
    let t = state.theme;
    state.click_regions.modal_list_rows.clear();
    if state.modal != OverlayModal::None
        && !matches!(state.modal, OverlayModal::ThemePicker { .. })
    {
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
            let cursor = *cursor;
            let filter = filter.clone();
            pickers::draw_model_picker(f, state, t, compact, area, cursor, &filter);
        }
        OverlayModal::Settings { cursor } => {
            let cursor = *cursor;
            pickers::draw_settings(f, state, t, compact, area, cursor);
        }
        OverlayModal::Sessions { cursor } => {
            let cursor = *cursor;
            sessions::draw_sessions(f, state, t, compact, area, cursor);
        }
        OverlayModal::ConfirmPruneStaleSessions { count, .. } => {
            let count = *count;
            sessions::draw_confirm_prune_stale_sessions(f, t, compact, area, count);
        }
        OverlayModal::ConfirmSessionDelete { row, .. } => {
            sessions::draw_confirm_session_delete(f, t, compact, area, &row.id);
        }
        OverlayModal::Integrations => {
            info::draw_integrations(f, state, t, compact, area);
        }
        OverlayModal::Plan => {
            info::draw_plan(f, state, t, compact, area);
        }
        OverlayModal::Details => {
            info::draw_details(f, state, t, compact, area);
        }
        OverlayModal::Jobs { cursor } => {
            let cursor = *cursor;
            info::draw_jobs(f, state, t, compact, area, cursor);
        }
        OverlayModal::Doctor => {
            info::draw_doctor(f, state, t, compact, area);
        }
        OverlayModal::Audit => {
            info::draw_audit(f, state, t, compact, area);
        }
        OverlayModal::Logs => {
            info::draw_logs(f, state, t, compact, area);
        }
        OverlayModal::Policy => {
            info::draw_policy(f, state, t, compact, area);
        }
        OverlayModal::RoutingExplain => {
            info::draw_routing_explain(f, state, t, compact, area);
        }
        OverlayModal::Onboarding(ob) => {
            let ob = ob.clone();
            onboarding::draw_onboarding(f, state, t, compact, area, &ob);
        }
        OverlayModal::Endpoints(mode) => {
            let mode = mode.clone();
            endpoints::draw_endpoints(f, state, t, compact, area, mode.as_ref());
        }
        OverlayModal::ActionPalette { cursor, filter } => {
            let cursor = *cursor;
            let filter = filter.clone();
            pickers::draw_action_palette(f, state, t, compact, area, cursor, &filter);
        }
        OverlayModal::ThemePicker { cursor, previous } => {
            let cursor = *cursor;
            let previous = *previous;
            pickers::draw_theme_picker(f, state, t, compact, area, cursor, previous);
        }
        OverlayModal::KeybindingsHelp => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::llm::{detect_capabilities, ProviderKind};
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;

    async fn test_state(theme: TuiTheme) -> TuiState {
        let workspace = std::env::temp_dir().join(format!("champ-modals-ui-{}", std::process::id()));
        let endpoint = crate::agent::llm::LlmEndpoint {
            id: "modals-ui-test".into(),
            name: "modals-ui-test".into(),
            kind: ProviderKind::Ollama,
            base_url: "http://127.0.0.1:9".into(),
            model: "test".into(),
            api_key: None,
            capabilities: detect_capabilities(ProviderKind::Ollama, "test", None),
        };
        let ctx = crate::agent::AgentRuntimeContext::new(&workspace, endpoint, false, false).await;
        TuiState::new(&workspace, &ctx, theme)
    }

    fn buffer_text(terminal: &Terminal<TestBackend>, width: u16, height: u16) -> String {
        let buf = terminal.backend().buffer();
        (0..height)
            .map(|y| (0..width).map(|x| buf[(x, y)].symbol()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[tokio::test]
    async fn settings_modal_renders_in_light_and_midnight_indigo() {
        for theme in [TuiTheme::Light, TuiTheme::MidnightIndigo] {
            let mut state = test_state(theme).await;
            state.modal = OverlayModal::Settings { cursor: 1 };
            let mut terminal = Terminal::new(TestBackend::new(100, 30)).unwrap();
            terminal
                .draw(|f| draw_overlay_modal(f, &mut state, false, f.area()))
                .unwrap();
            let rendered = buffer_text(&terminal, 100, 30);
            assert!(rendered.contains("Settings"), "missing title for {theme:?}");
            assert!(
                rendered.contains("Permission Mode: supervised"),
                "missing option for {theme:?}"
            );
        }
    }

    #[tokio::test]
    async fn action_palette_modal_renders_in_light_and_midnight_indigo() {
        for theme in [TuiTheme::Light, TuiTheme::MidnightIndigo] {
            let mut state = test_state(theme).await;
            state.modal = OverlayModal::ActionPalette {
                cursor: 0,
                filter: String::new(),
            };
            let mut terminal = Terminal::new(TestBackend::new(100, 30)).unwrap();
            terminal
                .draw(|f| draw_overlay_modal(f, &mut state, false, f.area()))
                .unwrap();
            let rendered = buffer_text(&terminal, 100, 30);
            assert!(rendered.contains("Actions"), "missing title for {theme:?}");
            assert!(rendered.contains("Filter:"), "missing filter for {theme:?}");
        }
    }

    #[tokio::test]
    async fn help_modal_renders_in_light_and_midnight_indigo() {
        for theme in [TuiTheme::Light, TuiTheme::MidnightIndigo] {
            let mut state = test_state(theme).await;
            state.show_keybindings = true;
            state.modal = OverlayModal::KeybindingsHelp;
            let mut terminal = Terminal::new(TestBackend::new(100, 30)).unwrap();
            terminal
                .draw(|f| super::super::render::draw_ui(f, &mut state))
                .unwrap();
            let rendered = buffer_text(&terminal, 100, 30);
            assert!(
                rendered.contains("Esc") || rendered.contains("Help"),
                "missing keybindings help content for {theme:?}"
            );
        }
    }

    #[tokio::test]
    async fn theme_picker_modal_lists_all_presets_with_live_preview_hint() {
        let mut state = test_state(TuiTheme::MidnightIndigo).await;
        state.modal = OverlayModal::ThemePicker {
            cursor: 2,
            previous: TuiTheme::MidnightIndigo,
        };
        let mut terminal = Terminal::new(TestBackend::new(100, 30)).unwrap();
        terminal
            .draw(|f| draw_overlay_modal(f, &mut state, false, f.area()))
            .unwrap();
        let text = buffer_text(&terminal, 100, 30);
        for preset in TuiTheme::ALL {
            assert!(
                text.contains(preset.label()),
                "theme picker missing preset {}",
                preset.label()
            );
        }
        assert!(text.contains("Live Preview"));
    }
}
