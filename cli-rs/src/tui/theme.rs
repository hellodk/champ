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
            TuiTheme::MidnightIndigo => Self::midnight_indigo(),
            TuiTheme::Aurora => Self::aurora(),
            TuiTheme::WarmPaper => Self::warm_paper(),
            TuiTheme::AmberTerminal => Self::amber_terminal(),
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

    pub const fn midnight_indigo() -> Self {
        Self {
            bg: Color::Rgb(13, 16, 32),
            card_bg: Color::Rgb(21, 26, 48),
            elevated_bg: Color::Rgb(30, 37, 66),
            user_card_bg: Color::Rgb(30, 41, 82),
            selected_bg: Color::Rgb(39, 49, 89),
            keycap_bg: Color::Rgb(30, 37, 66),
            keycap_fg: Color::Rgb(226, 232, 240),
            fg_primary: Color::Rgb(241, 245, 249),
            fg_secondary: Color::Rgb(203, 213, 225),
            fg_tertiary: Color::Rgb(148, 163, 184),
            border: Color::Rgb(45, 54, 92),
            accent: Color::Rgb(165, 180, 252),
            success: Color::Rgb(52, 211, 153),
            warning: Color::Rgb(251, 191, 36),
            error: Color::Rgb(251, 113, 133),
            sem_read: Color::Rgb(103, 232, 249),
            sem_write: Color::Rgb(251, 191, 36),
            sem_shell: Color::Rgb(244, 114, 182),
            sem_mcp: Color::Rgb(196, 181, 253),
            diff_add_bg: Color::Rgb(0x08, 0x36, 0x28),
            diff_del_bg: Color::Rgb(0x48, 0x14, 0x22),
        }
    }

    pub const fn aurora() -> Self {
        Self {
            bg: Color::Rgb(10, 20, 24),
            card_bg: Color::Rgb(17, 32, 38),
            elevated_bg: Color::Rgb(23, 45, 54),
            user_card_bg: Color::Rgb(19, 50, 64),
            selected_bg: Color::Rgb(28, 59, 72),
            keycap_bg: Color::Rgb(23, 45, 54),
            keycap_fg: Color::Rgb(224, 242, 254),
            fg_primary: Color::Rgb(240, 249, 255),
            fg_secondary: Color::Rgb(203, 213, 225),
            fg_tertiary: Color::Rgb(148, 163, 184),
            border: Color::Rgb(35, 66, 78),
            accent: Color::Rgb(56, 189, 248),
            success: Color::Rgb(74, 222, 128),
            warning: Color::Rgb(250, 204, 21),
            error: Color::Rgb(251, 113, 133),
            sem_read: Color::Rgb(94, 234, 212),
            sem_write: Color::Rgb(250, 204, 21),
            sem_shell: Color::Rgb(244, 114, 182),
            sem_mcp: Color::Rgb(192, 132, 252),
            diff_add_bg: Color::Rgb(0x07, 0x3A, 0x24),
            diff_del_bg: Color::Rgb(0x46, 0x14, 0x20),
        }
    }

    pub const fn warm_paper() -> Self {
        Self {
            bg: Color::Rgb(250, 248, 245),
            card_bg: Color::Rgb(255, 255, 255),
            elevated_bg: Color::Rgb(243, 239, 234),
            user_card_bg: Color::Rgb(238, 242, 255),
            selected_bg: Color::Rgb(224, 231, 255),
            keycap_bg: Color::Rgb(231, 229, 228),
            keycap_fg: Color::Rgb(28, 25, 23),
            fg_primary: Color::Rgb(28, 25, 23),
            fg_secondary: Color::Rgb(68, 64, 60),
            fg_tertiary: Color::Rgb(87, 83, 78),
            border: Color::Rgb(214, 211, 209),
            accent: Color::Rgb(29, 78, 216),
            success: Color::Rgb(21, 128, 61),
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

    pub const fn amber_terminal() -> Self {
        Self {
            bg: Color::Rgb(15, 15, 15),
            card_bg: Color::Rgb(23, 23, 23),
            elevated_bg: Color::Rgb(34, 34, 34),
            user_card_bg: Color::Rgb(43, 33, 18),
            selected_bg: Color::Rgb(56, 44, 24),
            keycap_bg: Color::Rgb(38, 38, 38),
            keycap_fg: Color::Rgb(250, 247, 242),
            fg_primary: Color::Rgb(250, 247, 242),
            fg_secondary: Color::Rgb(214, 211, 209),
            fg_tertiary: Color::Rgb(168, 162, 158),
            border: Color::Rgb(63, 58, 50),
            accent: Color::Rgb(245, 158, 11),
            success: Color::Rgb(74, 222, 128),
            warning: Color::Rgb(251, 191, 36),
            error: Color::Rgb(248, 113, 113),
            sem_read: Color::Rgb(103, 232, 249),
            sem_write: Color::Rgb(245, 158, 11),
            sem_shell: Color::Rgb(251, 146, 60),
            sem_mcp: Color::Rgb(196, 181, 253),
            diff_add_bg: Color::Rgb(0x0A, 0x35, 0x1E),
            diff_del_bg: Color::Rgb(0x45, 0x14, 0x14),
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
        Self::from_tui_theme(theme)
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
    fn all_theme_presets_are_distinct_and_wcag_aa_compliant() {
        let presets = [
            ("light", TuiTheme::Light, ThemeTokens::light()),
            ("dark", TuiTheme::Dark, ThemeTokens::dark()),
            (
                "indigo",
                TuiTheme::MidnightIndigo,
                ThemeTokens::midnight_indigo(),
            ),
            ("aurora", TuiTheme::Aurora, ThemeTokens::aurora()),
            ("paper", TuiTheme::WarmPaper, ThemeTokens::warm_paper()),
            (
                "amber",
                TuiTheme::AmberTerminal,
                ThemeTokens::amber_terminal(),
            ),
        ];

        assert_ne!(presets[0].2.bg, presets[1].2.bg);
        for (name, theme, tok) in presets {
            assert_ne!(tok.bg, tok.fg_primary, "{name} bg equals fg_primary");
            // Single source of truth alignment with TuiTheme
            assert_eq!(tok.bg, theme.bg(), "{name} bg mismatch");
            assert_eq!(tok.fg_primary, theme.fg(), "{name} fg mismatch");
            assert_eq!(tok.fg_secondary, theme.muted(), "{name} muted mismatch");
            assert_eq!(tok.accent, theme.accent(), "{name} accent mismatch");
            assert_eq!(tok.success, theme.ok(), "{name} ok mismatch");
            assert_eq!(tok.warning, theme.warn(), "{name} warn mismatch");
            assert_eq!(tok.error, theme.err(), "{name} err mismatch");
            assert_eq!(ThemeTokens::from_tui_theme(theme), tok);

            // WCAG AA >= 4.5:1 across card, selected, user, and keycap surfaces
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

    #[test]
    fn theme_name_parsing_and_toggle_preserve_compatibility() {
        assert_eq!(TuiTheme::from_flag(None), TuiTheme::Light);
        assert_eq!(TuiTheme::Light.toggle(), TuiTheme::Dark);
        assert_eq!(TuiTheme::Dark.toggle(), TuiTheme::Light);
        assert_eq!(TuiTheme::ALL.len(), 6);
        let mut cur = TuiTheme::Light;
        let mut seen = Vec::new();
        for _ in 0..TuiTheme::ALL.len() {
            seen.push(cur);
            cur = cur.cycle_all();
        }
        assert_eq!(seen.as_slice(), &TuiTheme::ALL);
        assert_eq!(cur, TuiTheme::Light);
        assert_eq!(TuiTheme::parse_name("light"), Some(TuiTheme::Light));
        assert_eq!(TuiTheme::parse_name("dark"), Some(TuiTheme::Dark));
        assert_eq!(TuiTheme::parse_name("indigo"), Some(TuiTheme::MidnightIndigo));
        assert_eq!(TuiTheme::parse_name("aurora"), Some(TuiTheme::Aurora));
        assert_eq!(TuiTheme::parse_name("paper"), Some(TuiTheme::WarmPaper));
        assert_eq!(TuiTheme::parse_name("amber"), Some(TuiTheme::AmberTerminal));
        assert_eq!(TuiTheme::parse_name("unknown"), None);
    }
}
