//! Componentized Ratatui building blocks implementing a consistent interaction contract.

pub mod diff_view;
pub mod error_card;
pub mod toast;

use crossterm::event::KeyEvent;
use ratatui::layout::Rect;
use ratatui::Frame;

use super::theme::ThemeTokens;

/// Result of routing a terminal event to a focused component.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EventResult {
    /// Event was handled by this component; stop propagation.
    Consumed,
    /// Event was not applicable; bubble to parent/global handler.
    Ignored,
}

/// Uniform interface for focused, independently testable TUI components.
pub trait TuiComponent {
    fn handle_key(&mut self, key: KeyEvent) -> EventResult;
    fn render(&self, frame: &mut Frame, area: Rect, tokens: &ThemeTokens);
}
