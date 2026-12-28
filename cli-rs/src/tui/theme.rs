//! Accessible WCAG-compliant semantic color tokens for the TUI.
//!
//! Centralizes all light/dark theme colors so components never hardcode ad-hoc hex values.

use ratatui::style::Color;

use super::state::TuiTheme;

/// Returns true when the terminal advertises 24-bit truecolor support via `COLORTERM`.
pub fn supports_truecolor() -> bool {
    let ct = std::env::var("COLORTERM").unwrap_or_default();
    let lower = ct.to_ascii_lowercase();
    lower.contains("truecolor") || lower.contains("24bit")
}

/// Semantic palette matching the Light and Dark design token specification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ThemeTokens {
    pub bg: Color,
    pub card_bg: Color,
    pub elevated_bg: Color,
    pub user_card_bg: Color,
    pub selected_bg: Color,
    pub keycap_bg: Color,
    pub keycap_fg: Color,
    pub fg_primary: Color,
    pub fg_secondary: Color,
    pub fg_tertiary: Color,
    pub border: Color,
    pub accent: Color,
    pub success: Color,
    pub warning: Color,
    pub error: Color,
    pub sem_read: Color,
    pub sem_write: Color,
    pub sem_shell: Color,
    pub sem_mcp: Color,
    pub diff_add_bg: Color,
    pub diff_del_bg: Color,
}

impl ThemeTokens {
    pub fn from_tui_theme(theme: TuiTheme) -> Self {
        match theme {
            TuiTheme::Light => Self::light(),
            TuiTheme::Dark => Self::dark(),
        }
    }

    pub const fn light() -> Self {
        Self {
            bg: Color::Rgb(249, 250, 251),
            card_bg: Color::Rgb(255, 255, 255),
            elevated_bg: Color::Rgb(243, 244, 246),
            user_card_bg: Color::Rgb(239, 246, 255),
            selected_bg: Color::Rgb(219, 234, 254),
            keycap_bg: Color::Rgb(229, 231, 235),
            keycap_fg: Color::Rgb(31, 41, 55),
            fg_primary: Color::Rgb(17, 24, 39),
            fg_secondary: Color::Rgb(75, 85, 99),
            fg_tertiary: Color::Rgb(75, 85, 99),
            border: Color::Rgb(209, 213, 219),
            accent: Color::Rgb(29, 78, 216),
            success: Color::Rgb(22, 101, 52),
            warning: Color::Rgb(180, 83, 9),
            error: Color::Rgb(185, 28, 28),
            sem_read: Color::Rgb(14, 116, 144),
            sem_write: Color::Rgb(180, 83, 9),
            sem_shell: Color::Rgb(190, 24, 93),
            sem_mcp: Color::Rgb(109, 40, 217),
            diff_add_bg: Color::Rgb(0xEC, 0xFD, 0xF5),
            diff_del_bg: Color::Rgb(0xFE, 0xF2, 0xF2),
        }
    }

    pub const fn dark() -> Self {
        Self {
            bg: Color::Rgb(11, 15, 25),
            card_bg: Color::Rgb(17, 24, 39),
            elevated_bg: Color::Rgb(23, 32, 51),
            user_card_bg: Color::Rgb(23, 37, 84),
            selected_bg: Color::Rgb(30, 41, 59),
            keycap_bg: Color::Rgb(30, 41, 59),
            keycap_fg: Color::Rgb(226, 232, 240),
            fg_primary: Color::Rgb(249, 250, 251),
            fg_secondary: Color::Rgb(203, 213, 225),
            fg_tertiary: Color::Rgb(148, 163, 184),
            border: Color::Rgb(55, 65, 81),
            accent: Color::Rgb(96, 165, 250),
            success: Color::Rgb(74, 222, 128),
            warning: Color::Rgb(251, 191, 36),
            error: Color::Rgb(248, 113, 113),
            sem_read: Color::Rgb(103, 232, 249),
            sem_write: Color::Rgb(251, 191, 36),
            sem_shell: Color::Rgb(249, 168, 212),
            sem_mcp: Color::Rgb(196, 181, 253),
            diff_add_bg: Color::Rgb(0x06, 0x3A, 0x22),
            diff_del_bg: Color::Rgb(0x45, 0x12, 0x16),
        }
    }

    pub const fn monochrome() -> Self {
        Self {
            bg: Color::Reset,
            card_bg: Color::Reset,
            elevated_bg: Color::Reset,
            user_card_bg: Color::Reset,
            selected_bg: Color::Reset,
            keycap_bg: Color::Reset,
            keycap_fg: Color::Reset,
            fg_primary: Color::Reset,
            fg_secondary: Color::Reset,
            fg_tertiary: Color::Reset,
            border: Color::Reset,
            accent: Color::Reset,
            success: Color::Reset,
            warning: Color::Reset,
            error: Color::Reset,
            sem_read: Color::Reset,
            sem_write: Color::Reset,
            sem_shell: Color::Reset,
            sem_mcp: Color::Reset,
            diff_add_bg: Color::Reset,
            diff_del_bg: Color::Reset,
        }
    }

    pub fn for_theme(theme: TuiTheme) -> Self {
        if super::animations::no_color_enabled() {
            return Self::monochrome();
        }
        match theme {
            TuiTheme::Light => Self::light(),
            TuiTheme::Dark => Self::dark(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn luminance(color: Color) -> f64 {
        fn channel(v: u8) -> f64 {
            let s = (v as f64) / 255.0;
            if s <= 0.03928 {
                s / 12.92
            } else {
                ((s + 0.055) / 1.055).powf(2.4)
            }
        }
        match color {
            Color::Rgb(r, g, b) => 0.2126 * channel(r) + 0.7152 * channel(g) + 0.0722 * channel(b),
            _ => panic!("expected RGB color token"),
        }
    }

    fn contrast_ratio(a: Color, b: Color) -> f64 {
        let la = luminance(a);
        let lb = luminance(b);
        let (hi, lo) = if la >= lb { (la, lb) } else { (lb, la) };
        (hi + 0.05) / (lo + 0.05)
    }

    #[test]
    fn light_and_dark_tokens_are_distinct_and_high_contrast() {
        let light = ThemeTokens::light();
        let dark = ThemeTokens::dark();
        assert_ne!(light.bg, light.fg_primary);
        assert_ne!(dark.bg, dark.fg_primary);
        assert_ne!(light.bg, dark.bg);

        // Single source of truth alignment with TuiTheme
        assert_eq!(light.bg, TuiTheme::Light.bg());
        assert_eq!(light.fg_primary, TuiTheme::Light.fg());
        assert_eq!(light.fg_secondary, TuiTheme::Light.muted());
        assert_eq!(light.accent, TuiTheme::Light.accent());
        assert_eq!(light.success, TuiTheme::Light.ok());
        assert_eq!(light.warning, TuiTheme::Light.warn());
        assert_eq!(light.error, TuiTheme::Light.err());
        assert_eq!(dark.bg, TuiTheme::Dark.bg());
        assert_eq!(dark.fg_primary, TuiTheme::Dark.fg());
        assert_eq!(dark.fg_secondary, TuiTheme::Dark.muted());
        assert_eq!(dark.accent, TuiTheme::Dark.accent());
        assert_eq!(dark.success, TuiTheme::Dark.ok());
        assert_eq!(dark.warning, TuiTheme::Dark.warn());
        assert_eq!(dark.error, TuiTheme::Dark.err());

        // WCAG AA >= 4.5:1 across card, selected, user, and keycap surfaces
        for (name, tok) in [("light", light), ("dark", dark)] {
            for (label, fg, bg) in [
                ("fg_primary/card_bg", tok.fg_primary, tok.card_bg),
                ("fg_secondary/card_bg", tok.fg_secondary, tok.card_bg),
                ("fg_tertiary/card_bg", tok.fg_tertiary, tok.card_bg),
                ("accent/card_bg", tok.accent, tok.card_bg),
                ("accent/selected_bg", tok.accent, tok.selected_bg),
                ("fg_primary/selected_bg", tok.fg_primary, tok.selected_bg),
                ("accent/user_card_bg", tok.accent, tok.user_card_bg),
                ("keycap_fg/keycap_bg", tok.keycap_fg, tok.keycap_bg),
                ("success/card_bg", tok.success, tok.card_bg),
                ("warning/card_bg", tok.warning, tok.card_bg),
                ("error/card_bg", tok.error, tok.card_bg),
                ("sem_read/card_bg", tok.sem_read, tok.card_bg),
                ("sem_write/card_bg", tok.sem_write, tok.card_bg),
                ("sem_shell/card_bg", tok.sem_shell, tok.card_bg),
                ("sem_mcp/card_bg", tok.sem_mcp, tok.card_bg),
            ] {
                assert!(
                    contrast_ratio(fg, bg) >= 4.5,
                    "{name} {label} contrast {:.2} below WCAG AA 4.5:1",
                    contrast_ratio(fg, bg)
                );
            }
        }
    }
}
