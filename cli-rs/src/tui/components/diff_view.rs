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
    pub side_by_side: bool,
}

impl DiffViewComponent {
    pub fn new(title: impl Into<String>, diff_text: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            diff_text: diff_text.into(),
            scroll: 0,
            side_by_side: false,
        }
    }

    pub fn with_scroll(mut self, scroll: u16) -> Self {
        self.scroll = scroll;
        self
    }

    pub fn with_side_by_side(mut self, enabled: bool) -> Self {
        self.side_by_side = enabled;
        self
    }

    pub fn styled_lines(&self, tokens: &ThemeTokens) -> Vec<Line<'static>> {
        let no_color = crate::tui::animations::no_color_enabled();
        self.diff_text
            .lines()
            .map(|raw| {
                let owned = raw.to_string();
                if no_color {
                    return Line::from(Span::raw(owned));
                }
                if raw.starts_with("+++") || raw.starts_with("---") || raw.starts_with("diff --git") {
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

    pub fn side_by_side_lines(&self, width: u16, tokens: &ThemeTokens) -> Vec<Line<'static>> {
        let no_color = crate::tui::animations::no_color_enabled();
        let col_w = (width.saturating_sub(3) / 2).max(12) as usize;
        let pad_col = |s: &str| -> String {
            let mut clipped: String = s.chars().take(col_w).collect();
            let cur = clipped.chars().count();
            if cur < col_w {
                clipped.push_str(&" ".repeat(col_w - cur));
            }
            clipped
        };

        let mut out = Vec::new();
        let mut pending_del: Vec<&str> = Vec::new();
        let mut pending_add: Vec<&str> = Vec::new();

        let flush_pairs =
            |del: &mut Vec<&str>, add: &mut Vec<&str>, out: &mut Vec<Line<'static>>| {
                let n = del.len().max(add.len());
                for i in 0..n {
                    let left = del.get(i).copied().unwrap_or("");
                    let right = add.get(i).copied().unwrap_or("");
                    let left_str = pad_col(left);
                    let right_str = pad_col(right);
                    if no_color {
                        out.push(Line::from(format!("{left_str} │ {right_str}")));
                    } else {
                        let l_style = if left.is_empty() {
                            Style::default().fg(tokens.fg_tertiary)
                        } else {
                            Style::default().fg(tokens.error).bg(tokens.diff_del_bg)
                        };
                        let r_style = if right.is_empty() {
                            Style::default().fg(tokens.fg_tertiary)
                        } else {
                            Style::default().fg(tokens.success).bg(tokens.diff_add_bg)
                        };
                        out.push(Line::from(vec![
                            Span::styled(left_str, l_style),
                            Span::styled(" │ ", Style::default().fg(tokens.border)),
                            Span::styled(right_str, r_style),
                        ]));
                    }
                }
                del.clear();
                add.clear();
            };

        for raw in self.diff_text.lines() {
            if raw.starts_with("+++") || raw.starts_with("---") || raw.starts_with("diff --git") {
                flush_pairs(&mut pending_del, &mut pending_add, &mut out);
                if no_color {
                    out.push(Line::from(Span::raw(raw.to_string())));
                } else {
                    out.push(Line::from(Span::styled(
                        raw.to_string(),
                        Style::default()
                            .fg(tokens.fg_primary)
                            .add_modifier(Modifier::BOLD),
                    )));
                }
            } else if raw.starts_with("@@") {
                flush_pairs(&mut pending_del, &mut pending_add, &mut out);
                if no_color {
                    out.push(Line::from(Span::raw(raw.to_string())));
                } else {
                    out.push(Line::from(Span::styled(
                        raw.to_string(),
                        Style::default()
                            .fg(tokens.accent)
                            .add_modifier(Modifier::BOLD),
                    )));
                }
            } else if raw.starts_with('-') {
                pending_del.push(raw);
            } else if raw.starts_with('+') {
                pending_add.push(raw);
            } else {
                flush_pairs(&mut pending_del, &mut pending_add, &mut out);
                let col = pad_col(raw);
                if no_color {
                    out.push(Line::from(format!("{col} │ {col}")));
                } else {
                    let st = Style::default().fg(tokens.fg_secondary);
                    out.push(Line::from(vec![
                        Span::styled(col.clone(), st),
                        Span::styled(" │ ", Style::default().fg(tokens.border)),
                        Span::styled(col, st),
                    ]));
                }
            }
        }
        flush_pairs(&mut pending_del, &mut pending_add, &mut out);
        out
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
            KeyCode::Char('s') => {
                self.side_by_side = !self.side_by_side;
                EventResult::Consumed
            }
            _ => EventResult::Ignored,
        }
    }

    fn render(&self, frame: &mut Frame, area: Rect, tokens: &ThemeTokens) {
        let mode_tag = if self.side_by_side && area.width >= 60 {
            "side-by-side"
        } else {
            "unified"
        };
        let block = Block::default()
            .title(format!(" {} ({mode_tag}) ", self.title))
            .borders(Borders::ALL)
            .border_style(Style::default().fg(tokens.border))
            .style(Style::default().bg(tokens.card_bg));
        let inner_w = area.width.saturating_sub(2);
        let lines = if self.side_by_side && inner_w >= 56 {
            self.side_by_side_lines(inner_w, tokens)
        } else {
            self.styled_lines(tokens)
        };
        let widget = Paragraph::new(lines)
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
