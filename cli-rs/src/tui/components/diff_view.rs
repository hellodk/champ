//! Accessible unified diff viewer component for file edits, `/review`, and approval cards.
//!
//! Uses both high-contrast semantic colors AND explicit `+` / `-` / `@@` markers so
//! additions and deletions are distinguishable without relying on color alone.

use crossterm::event::{KeyCode, KeyEvent};
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Paragraph, Wrap};
use ratatui::Frame;

use super::{EventResult, TuiComponent};
use crate::tui::theme::ThemeTokens;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffViewComponent {
    pub title: String,
    pub diff_text: String,
    pub scroll: u16,
}

impl DiffViewComponent {
    pub fn new(title: impl Into<String>, diff_text: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            diff_text: diff_text.into(),
            scroll: 0,
        }
    }

    pub fn styled_lines(&self, tokens: &ThemeTokens) -> Vec<Line<'static>> {
        self.diff_text
            .lines()
            .map(|raw| {
                let owned = raw.to_string();
                if raw.starts_with("+++") || raw.starts_with("---") {
                    Line::from(Span::styled(
                        owned,
                        Style::default()
                            .fg(tokens.fg_primary)
                            .add_modifier(Modifier::BOLD),
                    ))
                } else if raw.starts_with("@@") {
                    Line::from(Span::styled(
                        owned,
                        Style::default()
                            .fg(tokens.accent)
                            .add_modifier(Modifier::BOLD),
                    ))
                } else if raw.starts_with('+') {
                    Line::from(Span::styled(
                        owned,
                        Style::default().fg(tokens.success).bg(tokens.diff_add_bg),
                    ))
                } else if raw.starts_with('-') {
                    Line::from(Span::styled(
                        owned,
                        Style::default().fg(tokens.error).bg(tokens.diff_del_bg),
                    ))
                } else {
                    Line::from(Span::styled(
                        owned,
                        Style::default().fg(tokens.fg_secondary),
                    ))
                }
            })
            .collect()
    }
}

impl TuiComponent for DiffViewComponent {
    fn handle_key(&mut self, key: KeyEvent) -> EventResult {
        match key.code {
            KeyCode::Down | KeyCode::Char('j') => {
                self.scroll = self.scroll.saturating_add(1);
                EventResult::Consumed
            }
            KeyCode::Up | KeyCode::Char('k') => {
                self.scroll = self.scroll.saturating_sub(1);
                EventResult::Consumed
            }
            KeyCode::PageDown => {
                self.scroll = self.scroll.saturating_add(10);
                EventResult::Consumed
            }
            KeyCode::PageUp => {
                self.scroll = self.scroll.saturating_sub(10);
                EventResult::Consumed
            }
            _ => EventResult::Ignored,
        }
    }

    fn render(&self, frame: &mut Frame, area: Rect, tokens: &ThemeTokens) {
        let block = Block::default()
            .title(format!(" {} ", self.title))
            .borders(Borders::ALL)
            .border_style(Style::default().fg(tokens.border))
            .style(Style::default().bg(tokens.card_bg));
        let widget = Paragraph::new(self.styled_lines(tokens))
            .block(block)
            .scroll((self.scroll, 0))
            .wrap(Wrap { trim: false });
        frame.render_widget(widget, area);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;

    #[test]
    fn renders_unified_diff_across_small_and_wide_backends() {
        let diff =
            "--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -1,2 +1,2 @@\n-old line\n+new line\n context";
        let mut comp = DiffViewComponent::new("src/lib.rs", diff);
        let tokens = ThemeTokens::dark();

        assert_eq!(
            comp.handle_key(KeyEvent::from(KeyCode::Char('j'))),
            EventResult::Consumed
        );
        assert_eq!(comp.scroll, 1);

        for (w, h) in [(60, 12), (120, 20)] {
            let backend = TestBackend::new(w, h);
            let mut terminal = Terminal::new(backend).unwrap();
            terminal
                .draw(|f| comp.render(f, f.area(), &tokens))
                .unwrap();
        }
    }
}
