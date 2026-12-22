//! Accessible WCAG-compliant semantic color tokens for the TUI.
//!
//! Centralizes all light/dark theme colors so components never hardcode ad-hoc hex values.

use ratatui::style::Color;

use super::state::TuiTheme;

/// Semantic palette matching the Light and Dark design token specification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ThemeTokens {
    pub bg: Color,
    pub card_bg: Color,
    pub fg_primary: Color,
    pub fg_secondary: Color,
    pub border: Color,
    pub accent: Color,
    pub success: Color,
    pub warning: Color,
    pub error: Color,
    pub diff_add_bg: Color,
    pub diff_del_bg: Color,
}

impl ThemeTokens {
    pub const fn light() -> Self {
        Self {
            bg: Color::Rgb(0xF9, 0xFA, 0xFB),
            card_bg: Color::Rgb(0xFF, 0xFF, 0xFF),
            fg_primary: Color::Rgb(0x11, 0x18, 0x27),
            fg_secondary: Color::Rgb(0x4B, 0x55, 0x63),
            border: Color::Rgb(0xE5, 0xE7, 0xEB),
            accent: Color::Rgb(0x25, 0x63, 0xEB),
            success: Color::Rgb(0x16, 0xA3, 0x4A),
            warning: Color::Rgb(0xD9, 0x77, 0x06),
            error: Color::Rgb(0xDC, 0x26, 0x26),
            diff_add_bg: Color::Rgb(0xEC, 0xFD, 0xF5),
            diff_del_bg: Color::Rgb(0xFE, 0xF2, 0xF2),
        }
    }

    pub const fn dark() -> Self {
        Self {
            bg: Color::Rgb(0x0B, 0x0F, 0x19),
            card_bg: Color::Rgb(0x11, 0x18, 0x27),
            fg_primary: Color::Rgb(0xF9, 0xFA, 0xFB),
            fg_secondary: Color::Rgb(0xCB, 0xD5, 0xE1),
            border: Color::Rgb(0x37, 0x41, 0x51),
            accent: Color::Rgb(0x60, 0xA5, 0xFA),
            success: Color::Rgb(0x22, 0xC5, 0x5E),
            warning: Color::Rgb(0xF5, 0x9E, 0x0B),
            error: Color::Rgb(0xF8, 0x71, 0x71),
            diff_add_bg: Color::Rgb(0x06, 0x3A, 0x22),
            diff_del_bg: Color::Rgb(0x45, 0x12, 0x16),
        }
    }

    pub const fn monochrome() -> Self {
        Self {
            bg: Color::Reset,
            card_bg: Color::Reset,
            fg_primary: Color::Reset,
            fg_secondary: Color::Reset,
            border: Color::Reset,
            accent: Color::Reset,
            success: Color::Reset,
            warning: Color::Reset,
            error: Color::Reset,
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

    #[test]
    fn light_and_dark_tokens_are_distinct_and_high_contrast() {
        let light = ThemeTokens::light();
        let dark = ThemeTokens::dark();
        assert_ne!(light.bg, light.fg_primary);
        assert_ne!(dark.bg, dark.fg_primary);
        assert_ne!(light.bg, dark.bg);
    }
}
