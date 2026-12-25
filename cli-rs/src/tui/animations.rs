//! Polished, accessible terminal animation primitives for the Rust TUI.
//!
//! Covers:
//! - Animated thinking spinner (10-frame Braille + progressive ellipsis)
//! - Animated tool-execution indicator (4-frame rotating quadrant)
//! - Pulsing running-status indicator (4-phase intensity pulse for active runs/jobs)
//! - Animated modal/screen transitions (4-frame ease-out reveal)
//! - Blinking input caret
//!
//! Respects `CHAMP_REDUCE_MOTION=1` across ALL animations and `NO_COLOR`
//! (https://no-color.org/) for ANSI color suppression.

use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::Span;

const THINKING_FRAMES: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
const TOOL_EXEC_FRAMES: [&str; 4] = ["◐", "◓", "◑", "◒"];
const ELLIPSIS_FRAMES: [&str; 4] = ["", ".", "..", "..."];
const TRANSITION_TOTAL_TICKS: u8 = 4;

/// Returns true when the user has opted into reduced motion (`CHAMP_REDUCE_MOTION=1|true`).
pub fn reduced_motion_enabled() -> bool {
    std::env::var("CHAMP_REDUCE_MOTION")
        .ok()
        .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"))
}

/// Returns true when `NO_COLOR` is set to a non-empty value (https://no-color.org/).
pub fn no_color_enabled() -> bool {
    std::env::var_os("NO_COLOR").is_some_and(|v| !v.is_empty())
}

/// Blinking input caret for the composer (steady when reduced motion is enabled).
pub fn blinking_caret(tick: usize) -> &'static str {
    if reduced_motion_enabled() || (tick / 8).is_multiple_of(2) {
        "▏"
    } else {
        " "
    }
}

/// Smooth Braille spinner frame for active LLM thinking/streaming
/// (steady indicator when reduced motion is enabled).
pub fn thinking_spinner_frame(tick: usize) -> &'static str {
    if reduced_motion_enabled() {
        return "…";
    }
    THINKING_FRAMES[(tick / 2) % THINKING_FRAMES.len()]
}

/// Formatted thinking label with animated spinner and progressive dots
/// (steady text when reduced motion is enabled).
pub fn thinking_status_label(tick: usize, label: &str) -> String {
    if reduced_motion_enabled() {
        return format!("… {label}");
    }
    let spinner = thinking_spinner_frame(tick);
    let dots = ELLIPSIS_FRAMES[(tick / 4) % ELLIPSIS_FRAMES.len()];
    format!("{spinner} {label}{dots}")
}

/// Distinct rotating indicator for an actively executing tool card
/// (steady glyph when reduced motion is enabled).
pub fn tool_execution_indicator(tick: usize) -> &'static str {
    if reduced_motion_enabled() {
        return "●";
    }
    TOOL_EXEC_FRAMES[(tick / 2) % TOOL_EXEC_FRAMES.len()]
}

/// Pulsing running-status dot (`●` bold → `◉` normal → `○` dim → `◉` normal).
/// Honors both `CHAMP_REDUCE_MOTION` (steady `●`) and `NO_COLOR` (no color escapes).
pub fn pulsing_running_dot(tick: usize, active_color: Color, muted_color: Color) -> Span<'static> {
    let no_color = no_color_enabled();
    if reduced_motion_enabled() {
        let style = if no_color {
            Style::default()
        } else {
            Style::default().fg(active_color)
        };
        return Span::styled("●", style);
    }
    match (tick / 3) % 4 {
        0 => {
            let style = if no_color {
                Style::default().add_modifier(Modifier::BOLD)
            } else {
                Style::default()
                    .fg(active_color)
                    .add_modifier(Modifier::BOLD)
            };
            Span::styled("●", style)
        }
        1 | 3 => {
            let style = if no_color {
                Style::default()
            } else {
                Style::default().fg(active_color)
            };
            Span::styled("◉", style)
        }
        _ => {
            let style = if no_color {
                Style::default().add_modifier(Modifier::DIM)
            } else {
                Style::default().fg(muted_color).add_modifier(Modifier::DIM)
            };
            Span::styled("○", style)
        }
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

    /// Interpolate a centered modal/drawer `Rect` using a subtle 76% → 100% ease-out reveal.
    pub fn interpolate_rect(self, target: Rect) -> Rect {
        if self.is_complete() || reduced_motion_enabled() || target.width < 12 || target.height < 6
        {
            return target;
        }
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
        let _guard = crate::security::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let prev = std::env::var_os("CHAMP_REDUCE_MOTION");
        std::env::remove_var("CHAMP_REDUCE_MOTION");

        let s0 = thinking_spinner_frame(0);
        let s1 = thinking_spinner_frame(2);
        let s2 = thinking_spinner_frame(4);
        assert_ne!(s0, s1);
        assert_ne!(s1, s2);
        assert!(thinking_status_label(4, "Thinking").starts_with(s2));

        let t0 = tool_execution_indicator(0);
        let t1 = tool_execution_indicator(2);
        assert_ne!(t0, t1);

        if let Some(v) = prev {
            std::env::set_var("CHAMP_REDUCE_MOTION", v);
        }
    }

    #[test]
    fn reduced_motion_freezes_all_animations() {
        let _guard = crate::security::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let prev = std::env::var_os("CHAMP_REDUCE_MOTION");
        std::env::set_var("CHAMP_REDUCE_MOTION", "1");

        assert_eq!(blinking_caret(0), "▏");
        assert_eq!(blinking_caret(8), "▏");
        assert_eq!(thinking_spinner_frame(0), thinking_spinner_frame(4));
        assert_eq!(thinking_status_label(0, "Thinking"), "… Thinking");
        assert_eq!(tool_execution_indicator(0), tool_execution_indicator(4));
        assert_eq!(
            pulsing_running_dot(0, Color::Green, Color::Gray)
                .content
                .as_ref(),
            "●"
        );
        assert_eq!(
            pulsing_running_dot(6, Color::Green, Color::Gray)
                .content
                .as_ref(),
            "●"
        );
        let target = Rect::new(4, 2, 80, 24);
        assert_eq!(TransitionState::start().interpolate_rect(target), target);

        if let Some(v) = prev {
            std::env::set_var("CHAMP_REDUCE_MOTION", v);
        } else {
            std::env::remove_var("CHAMP_REDUCE_MOTION");
        }
    }

    #[test]
    fn no_color_strips_foreground_colors_from_pulsing_dot() {
        let _guard = crate::security::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let prev_nc = std::env::var_os("NO_COLOR");
        let prev_rm = std::env::var_os("CHAMP_REDUCE_MOTION");
        std::env::set_var("NO_COLOR", "1");
        std::env::remove_var("CHAMP_REDUCE_MOTION");

        let dot = pulsing_running_dot(0, Color::Green, Color::Gray);
        assert_eq!(dot.style.fg, None);
        let dot_mid = pulsing_running_dot(6, Color::Green, Color::Gray);
        assert_eq!(dot_mid.style.fg, None);

        if let Some(v) = prev_nc {
            std::env::set_var("NO_COLOR", v);
        } else {
            std::env::remove_var("NO_COLOR");
        }
        if let Some(v) = prev_rm {
            std::env::set_var("CHAMP_REDUCE_MOTION", v);
        }
    }

    #[test]
    fn screen_transition_eases_out_to_exact_target_rect() {
        let _guard = crate::security::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let prev = std::env::var_os("CHAMP_REDUCE_MOTION");
        std::env::remove_var("CHAMP_REDUCE_MOTION");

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

        if let Some(v) = prev {
            std::env::set_var("CHAMP_REDUCE_MOTION", v);
        }
    }
}
