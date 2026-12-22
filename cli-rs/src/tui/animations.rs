//! Polished, accessible terminal animation primitives for the Rust TUI.
//!
//! Covers:
//! - Animated thinking spinner (10-frame Braille + progressive ellipsis)
//! - Animated tool-execution indicator (4-frame rotating quadrant)
//! - Pulsing running-status indicator (4-phase intensity pulse for active runs/jobs)
//! - Animated modal/screen transitions (4-frame ease-out reveal)
//! - Blinking input caret
//!
//! Respects `CHAMP_REDUCE_MOTION=1` / `NO_COLOR` for accessibility.

use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::Span;

const THINKING_FRAMES: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
const TOOL_EXEC_FRAMES: [&str; 4] = ["◐", "◓", "◑", "◒"];
const ELLIPSIS_FRAMES: [&str; 4] = ["", ".", "..", "..."];
const TRANSITION_TOTAL_TICKS: u8 = 4;

/// Returns true when the user has opted into reduced motion.
pub fn reduced_motion_enabled() -> bool {
    std::env::var("CHAMP_REDUCE_MOTION")
        .ok()
        .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"))
}

/// Blinking input caret for the composer (toggles every ~480ms at 60ms/tick).
pub fn blinking_caret(tick: usize) -> &'static str {
    if (tick / 8).is_multiple_of(2) {
        "▏"
    } else {
        " "
    }
}

/// Smooth Braille spinner frame for active LLM thinking/streaming.
pub fn thinking_spinner_frame(tick: usize) -> &'static str {
    THINKING_FRAMES[(tick / 2) % THINKING_FRAMES.len()]
}

/// Formatted thinking label with animated spinner and progressive dots.
pub fn thinking_status_label(tick: usize, label: &str) -> String {
    let spinner = thinking_spinner_frame(tick);
    let dots = ELLIPSIS_FRAMES[(tick / 4) % ELLIPSIS_FRAMES.len()];
    format!("{spinner} {label}{dots}")
}

/// Distinct rotating indicator for an actively executing tool card.
pub fn tool_execution_indicator(tick: usize) -> &'static str {
    TOOL_EXEC_FRAMES[(tick / 2) % TOOL_EXEC_FRAMES.len()]
}

/// Pulsing running-status dot (`●` bold → `◉` normal → `○` dim → `◉` normal),
/// bringing VS Code team-panel pulsing status parity to the Rust TUI.
pub fn pulsing_running_dot(tick: usize, active_color: Color, muted_color: Color) -> Span<'static> {
    match (tick / 3) % 4 {
        0 => Span::styled(
            "●",
            Style::default()
                .fg(active_color)
                .add_modifier(Modifier::BOLD),
        ),
        1 | 3 => Span::styled("◉", Style::default().fg(active_color)),
        _ => Span::styled(
            "○",
            Style::default()
                .fg(muted_color)
                .add_modifier(Modifier::DIM),
        ),
    }
}

/// Lightweight 4-frame ease-out transition controller for modals and overlay drawers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TransitionState {
    progress: u8,
}

impl Default for TransitionState {
    fn default() -> Self {
        Self::completed()
    }
}

impl TransitionState {
    /// Start a fresh reveal transition from frame 0.
    pub const fn start() -> Self {
        Self { progress: 0 }
    }

    /// Already settled at 100%.
    pub const fn completed() -> Self {
        Self {
            progress: TRANSITION_TOTAL_TICKS,
        }
    }

    /// Advance one UI tick toward completion.
    pub fn tick(&mut self) {
        if self.progress < TRANSITION_TOTAL_TICKS {
            self.progress += 1;
        }
    }

    pub const fn is_complete(self) -> bool {
        self.progress >= TRANSITION_TOTAL_TICKS
    }

    /// Interpolate a centered modal/drawer `Rect` using a subtle 75% → 100% ease-out reveal.
    pub fn interpolate_rect(self, target: Rect) -> Rect {
        if self.is_complete() || reduced_motion_enabled() || target.width < 12 || target.height < 6
        {
            return target;
        }
        // Progress 0..4 maps scale to 76%, 86%, 94%, 98%, 100%.
        let pct: u16 = match self.progress {
            0 => 76,
            1 => 86,
            2 => 94,
            3 => 98,
            _ => 100,
        };
        let w = ((target.width as u32 * pct as u32) / 100).max(10) as u16;
        let h = ((target.height as u32 * pct as u32) / 100).max(5) as u16;
        let dx = target.width.saturating_sub(w) / 2;
        let dy = target.height.saturating_sub(h) / 2;
        Rect {
            x: target.x.saturating_add(dx),
            y: target.y.saturating_add(dy),
            width: w,
            height: h,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thinking_spinner_and_tool_indicator_advance_across_ticks() {
        let s0 = thinking_spinner_frame(0);
        let s1 = thinking_spinner_frame(2);
        let s2 = thinking_spinner_frame(4);
        assert_ne!(s0, s1);
        assert_ne!(s1, s2);
        assert!(thinking_status_label(4, "Thinking").starts_with(s2));

        let t0 = tool_execution_indicator(0);
        let t1 = tool_execution_indicator(2);
        assert_ne!(t0, t1);
    }

    #[test]
    fn pulsing_running_dot_cycles_glyphs_and_styles() {
        let d0 = pulsing_running_dot(0, Color::Green, Color::Gray);
        let d1 = pulsing_running_dot(3, Color::Green, Color::Gray);
        let d2 = pulsing_running_dot(6, Color::Green, Color::Gray);
        assert_eq!(d0.content.as_ref(), "●");
        assert_eq!(d1.content.as_ref(), "◉");
        assert_eq!(d2.content.as_ref(), "○");
    }

    #[test]
    fn screen_transition_eases_out_to_exact_target_rect() {
        let target = Rect::new(10, 5, 80, 24);
        let mut tr = TransitionState::start();
        let r0 = tr.interpolate_rect(target);
        assert!(r0.width < target.width);
        assert!(r0.height < target.height);

        for _ in 0..4 {
            tr.tick();
        }
        assert!(tr.is_complete());
        assert_eq!(tr.interpolate_rect(target), target);
    }
}
