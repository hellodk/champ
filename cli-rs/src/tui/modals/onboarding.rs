//! Endpoint onboarding wizard overlay modal.

use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, List, ListItem, ListState, Paragraph, Wrap};
use ratatui::Frame;

use super::super::state::{
    format_model_display_name, OnboardingModalState, OnboardingStep, TuiState, TuiTheme,
};
use super::{blink_caret, centered_rect, modal_surface_style, record_list_rows};

pub(super) fn draw_onboarding(
    f: &mut Frame,
    state: &mut TuiState,
    t: TuiTheme,
    compact: bool,
    area: Rect,
    ob: &OnboardingModalState,
) {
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
        OnboardingStep::EnterUrl => {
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
        OnboardingStep::Probing { url } => {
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
        OnboardingStep::EnterAuth {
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
                input_spans.push(Span::styled(after.to_string(), Style::default().fg(t.fg())));
                Line::raw(before).width() as u16
            } else {
                let before_n = ob.auth_input[..cur].chars().count();
                let after_n = ob.auth_input[cur..].chars().count();
                input_spans.push(Span::styled("•".repeat(before_n), Style::default().fg(t.fg())));
                input_spans.push(Span::styled(caret, Style::default().fg(t.accent())));
                input_spans.push(Span::styled("•".repeat(after_n), Style::default().fg(t.fg())));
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
        OnboardingStep::SelectModel {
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
                    ListItem::new(Span::styled(format!("{sel}{label} {badges}{suffix}"), style))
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
        OnboardingStep::Saving => {
            let lines = vec![Line::from(Span::styled(
                "Saving endpoint & switching active model…",
                Style::default().fg(t.accent()),
            ))];
            f.render_widget(Paragraph::new(lines).style(modal_surface_style(t)), inner);
        }
    }
}
