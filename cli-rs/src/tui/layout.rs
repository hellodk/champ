//! Responsive terminal layout calculator for small, medium, and wide viewports.

use ratatui::layout::{Constraint, Direction, Layout, Rect};

/// Terminal width breakpoint governing chrome density and context rail visibility.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TerminalBreakpoint {
    /// `< 80` columns: single-column transcript + compact status bar; rail hidden.
    Compact,
    /// `80..120` columns: full status bar; rail toggleable as overlay.
    Medium,
    /// `>= 120` columns: full cockpit layout with persistent right context rail.
    Wide,
}

impl TerminalBreakpoint {
    pub const fn classify(width: u16) -> Self {
        if width < 80 {
            Self::Compact
        } else if width < 120 {
            Self::Medium
        } else {
            Self::Wide
        }
    }

    pub const fn shows_persistent_rail(self) -> bool {
        matches!(self, Self::Wide)
    }
}

/// Deterministic, non-overlapping regions computed for a single frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CockpitRects {
    pub breakpoint: TerminalBreakpoint,
    pub header: Rect,
    pub transcript: Rect,
    pub context_rail: Option<Rect>,
    pub composer: Rect,
    pub status_bar: Rect,
    pub toast_area: Rect,
}

/// Compute safe, non-overlapping layout rectangles for any terminal viewport.
pub fn compute_cockpit_layout(
    viewport: Rect,
    composer_lines: u16,
    rail_enabled: bool,
) -> CockpitRects {
    let breakpoint = TerminalBreakpoint::classify(viewport.width);
    let header_h = if viewport.height >= 12 { 1 } else { 0 };
    let status_h = if viewport.height >= 6 { 1 } else { 0 };
    let max_composer = viewport
        .height
        .saturating_sub(header_h + status_h + 4)
        .max(3);
    let composer_h = composer_lines.clamp(3, max_composer);

    let min_transcript = if viewport.height < 8 { 2 } else { 3 };
    let vertical = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(header_h),
            Constraint::Min(min_transcript),
            Constraint::Length(composer_h),
            Constraint::Length(status_h),
        ])
        .split(viewport);

    let body = vertical[1];
    let (transcript, context_rail) = if rail_enabled && breakpoint.shows_persistent_rail() {
        let rail_w = (body.width / 4).clamp(28, 40);
        let cols = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Min(40), Constraint::Length(rail_w)])
            .split(body);
        (cols[0], Some(cols[1]))
    } else {
        (body, None)
    };

    let toast_w = viewport.width.min(48);
    let toast_h = viewport.height.min(4);
    let toast_area = Rect {
        x: viewport.x + viewport.width.saturating_sub(toast_w + 1),
        y: viewport.y + header_h,
        width: toast_w,
        height: toast_h,
    };

    CockpitRects {
        breakpoint,
        header: vertical[0],
        transcript,
        context_rail,
        composer: vertical[2],
        status_bar: vertical[3],
        toast_area,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adapts_cleanly_across_small_medium_and_wide_terminals() {
        let small = compute_cockpit_layout(Rect::new(0, 0, 60, 20), 4, true);
        assert_eq!(small.breakpoint, TerminalBreakpoint::Compact);
        assert!(small.context_rail.is_none());
        assert!(small.transcript.height >= 10);

        let medium = compute_cockpit_layout(Rect::new(0, 0, 100, 30), 4, true);
        assert_eq!(medium.breakpoint, TerminalBreakpoint::Medium);
        assert!(medium.context_rail.is_none());

        let wide = compute_cockpit_layout(Rect::new(0, 0, 160, 45), 4, true);
        assert_eq!(wide.breakpoint, TerminalBreakpoint::Wide);
        let rail = wide.context_rail.expect("wide layout should include rail");
        assert!(rail.width >= 28 && rail.width <= 40);
        assert_eq!(wide.transcript.width + rail.width, 160);
    }

    #[test]
    fn handles_tiny_viewports_without_underflow() {
        let tiny = compute_cockpit_layout(Rect::new(0, 0, 20, 6), 10, true);
        assert!(tiny.composer.height >= 3);
        assert!(tiny.transcript.y + tiny.transcript.height <= 6);
    }
}
