//! Non-blocking transient notification toast queue for the TUI.

use std::collections::VecDeque;

use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph};
use ratatui::Frame;

use crate::tui::theme::ThemeTokens;

const MAX_QUEUED_TOASTS: usize = 6;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToastLevel {
    Info,
    Success,
    Warning,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToastItem {
    pub level: ToastLevel,
    pub message: String,
    pub remaining_ticks: u16,
}

/// Bounded queue of transient TUI notifications that auto-expire on UI ticks.
#[derive(Debug, Default, Clone)]
pub struct ToastQueue {
    items: VecDeque<ToastItem>,
}

impl ToastQueue {
    pub fn push(&mut self, level: ToastLevel, message: impl Into<String>, ttl_ticks: u16) {
        if self.items.len() == MAX_QUEUED_TOASTS {
            self.items.pop_front();
        }
        self.items.push_back(ToastItem {
            level,
            message: message.into(),
            remaining_ticks: ttl_ticks.max(1),
        });
    }

    pub fn tick(&mut self) {
        for item in &mut self.items {
            item.remaining_ticks = item.remaining_ticks.saturating_sub(1);
        }
        self.items.retain(|i| i.remaining_ticks > 0);
    }

    pub fn active(&self) -> Option<&ToastItem> {
        self.items.back()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn render(&self, frame: &mut Frame, area: Rect, tokens: &ThemeTokens) {
        let Some(item) = self.active() else {
            return;
        };
        if area.width < 12 || area.height < 3 {
            return;
        }
        let (badge, color) = match item.level {
            ToastLevel::Info => ("INFO", tokens.accent),
            ToastLevel::Success => ("OK", tokens.success),
            ToastLevel::Warning => ("WARN", tokens.warning),
            ToastLevel::Error => ("ERR", tokens.error),
        };
        frame.render_widget(Clear, area);
        let block = Block::default()
            .borders(Borders::ALL)
            .border_style(Style::default().fg(color))
            .style(Style::default().bg(tokens.card_bg));
        let line = Line::from(vec![
            Span::styled(
                format!("[{badge}] "),
                Style::default().fg(color).add_modifier(Modifier::BOLD),
            ),
            Span::styled(item.message.clone(), Style::default().fg(tokens.fg_primary)),
        ]);
        frame.render_widget(Paragraph::new(line).block(block), area);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expires_toasts_deterministically_on_tick() {
        let mut q = ToastQueue::default();
        q.push(ToastLevel::Success, "Model switched", 2);
        assert_eq!(q.active().unwrap().message, "Model switched");
        q.tick();
        assert!(!q.is_empty());
        q.tick();
        assert!(q.is_empty());
    }
}
