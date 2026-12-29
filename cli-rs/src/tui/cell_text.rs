//! Terminal-cell text selection helpers (grapheme / display-width aware).
//!
//! Ratatui paints wide glyphs across multiple buffer cells; mouse reports use
//! those cell coordinates. Selection must map columns to grapheme symbols, not
//! scalar `char` indexes in a flattened string.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::text::Span;
use unicode_segmentation::UnicodeSegmentation;

/// Display column width of a string summed over Unicode grapheme clusters.
pub fn display_width_str(text: &str) -> usize {
    text.graphemes(true)
        .map(|g| grapheme_display_width(g) as usize)
        .sum()
}

/// Truncate `text` to at most `max_cols` terminal display columns, appending `…`
/// when truncated. Grapheme- and double-width-safe for CJK, emoji, and combining marks.
pub fn truncate_display_width(text: &str, max_cols: usize) -> String {
    if max_cols == 0 {
        return String::new();
    }
    if display_width_str(text) <= max_cols {
        return text.to_string();
    }
    if max_cols == 1 {
        return "…".to_string();
    }
    let budget = max_cols - 1;
    let mut used = 0usize;
    let mut out = String::new();
    for g in text.graphemes(true) {
        let w = grapheme_display_width(g) as usize;
        if used + w > budget {
            break;
        }
        out.push_str(g);
        used += w;
    }
    out.push('…');
    out
}

/// Per-column cell symbols from the last rendered frame (for drag-to-copy).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FrameCellSnapshot {
    pub area: Rect,
    /// Row `i` matches buffer row `area.y + i`; each inner vec is `area.width` symbols.
    pub rows: Vec<Vec<String>>,
}

impl FrameCellSnapshot {
    pub fn snapshot_buffer(buf: &Buffer) -> Self {
        let area = buf.area;
        let mut rows = Vec::with_capacity(area.height as usize);
        for y in area.y..area.bottom() {
            let mut row = Vec::with_capacity(area.width as usize);
            for x in area.x..area.right() {
                let sym = buf
                    .cell((x, y))
                    .map(|c| c.symbol().to_string())
                    .unwrap_or_default();
                row.push(sym);
            }
            rows.push(row);
        }
        Self { area, rows }
    }
}

/// Map inclusive terminal column range `[x0, x1]` on one buffer row to text.
fn extract_row_cell_range(row: &[String], x0: usize, x1: usize) -> String {
    if row.is_empty() {
        return String::new();
    }
    let mut x0 = x0.min(row.len() - 1);
    let mut x1 = x1.min(row.len() - 1);
    if x0 > x1 {
        return String::new();
    }

    expand_to_grapheme_cell_bounds(row, &mut x0, &mut x1);

    let mut out = String::new();
    for cell in &row[x0..=x1] {
        let sym = cell.as_str();
        if !sym.is_empty() {
            out.push_str(sym);
        }
    }
    out
}

/// Wide glyphs occupy a leading cell plus trailing empty continuation cells.
fn expand_to_grapheme_cell_bounds(row: &[String], x0: &mut usize, x1: &mut usize) {
    while *x0 > 0 && row[*x0].is_empty() {
        *x0 -= 1;
    }
    while *x1 + 1 < row.len() && row[*x1 + 1].is_empty() {
        *x1 += 1;
    }
}

/// Extract copied text for a mouse selection using terminal cell coordinates.
pub fn extract_selected_text(
    snapshot: &FrameCellSnapshot,
    start: (u16, u16),
    end: (u16, u16),
) -> String {
    let (s, e) = if (start.1, start.0) <= (end.1, end.0) {
        (start, end)
    } else {
        (end, start)
    };

    let area = snapshot.area;
    if area.width == 0 || snapshot.rows.is_empty() {
        return String::new();
    }

    let mut out = Vec::new();
    for y in s.1..=e.1 {
        if y < area.y || y >= area.bottom() {
            continue;
        }
        let row_idx = (y - area.y) as usize;
        let Some(row) = snapshot.rows.get(row_idx) else {
            continue;
        };
        if row.is_empty() {
            out.push(String::new());
            continue;
        }

        let x0 = if y == s.1 {
            s.0.saturating_sub(area.x) as usize
        } else {
            0
        };
        let x1 = if y == e.1 {
            e.0.saturating_sub(area.x) as usize
        } else {
            row.len().saturating_sub(1)
        };

        if x0 < row.len() && x0 <= x1 {
            let slice = extract_row_cell_range(row, x0, x1);
            out.push(slice.trim_end().to_string());
        } else {
            out.push(String::new());
        }
    }
    out.join("\n").trim().to_string()
}

/// Display width of a single grapheme cluster (for tests and line simulation).
pub fn grapheme_display_width(cluster: &str) -> u16 {
    if cluster.is_empty() {
        return 0;
    }
    Span::raw(cluster).width() as u16
}

/// Build a synthetic cell row from text, matching Ratatui buffer layout for tests.
pub fn text_to_cell_row(text: &str, width: usize) -> Vec<String> {
    let mut row = vec![String::new(); width];
    let mut col = 0usize;
    for cluster in text.graphemes(true) {
        let w = grapheme_display_width(cluster) as usize;
        if w == 0 {
            continue;
        }
        if col >= width {
            break;
        }
        row[col] = cluster.to_string();
        for slot in 1..w {
            if col + slot < width {
                row[col + slot] = String::new();
            }
        }
        col += w;
    }
    row
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;

    fn snapshot_from_frame(
        width: u16,
        height: u16,
        draw: impl FnOnce(&mut ratatui::Frame),
    ) -> FrameCellSnapshot {
        let mut term = Terminal::new(TestBackend::new(width, height)).unwrap();
        term.draw(draw).unwrap();
        FrameCellSnapshot::snapshot_buffer(term.backend().buffer())
    }

    #[test]
    fn cjk_wide_glyph_selects_whole_cluster_by_cell_range() {
        let text = "status: OK 界面 done";
        let snap = snapshot_from_frame(24, 3, |f| {
            f.buffer_mut()
                .set_string(0, 0, text, ratatui::style::Style::default());
        });
        let row = text_to_cell_row(text, 24);
        let jie_col = row.iter().position(|s| s.as_str() == "界").expect("界");
        let y = snap.area.y;
        let text = extract_selected_text(&snap, (jie_col as u16, y), ((jie_col + 1) as u16, y));
        assert_eq!(text, "界");
    }

    #[test]
    fn ascii_selection_unchanged() {
        let snap = snapshot_from_frame(20, 1, |f| {
            f.buffer_mut()
                .set_string(0, 0, "hello world", ratatui::style::Style::default());
        });
        let y = snap.area.y;
        let text = extract_selected_text(&snap, (0, y), (4, y));
        assert_eq!(text, "hello");
    }

    #[test]
    fn combining_mark_stays_with_base_in_buffer_cell() {
        let text = "cafe\u{0301}";
        let snap = snapshot_from_frame(16, 1, |f| {
            f.buffer_mut()
                .set_string(0, 0, text, ratatui::style::Style::default());
        });
        let y = snap.area.y;
        let end_col = (text_to_cell_row(text, 16)
            .iter()
            .rposition(|s| !s.is_empty())
            .unwrap_or(0)) as u16;
        let out = extract_selected_text(&snap, (0, y), (end_col, y));
        assert_eq!(out, text);
    }

    #[test]
    fn zwj_emoji_selects_full_sequence() {
        let emoji = "👩‍💻";
        let snap = snapshot_from_frame(12, 1, |f| {
            f.buffer_mut()
                .set_string(0, 0, emoji, ratatui::style::Style::default());
        });
        assert!(grapheme_display_width(emoji) >= 2);
        let y = snap.area.y;
        let end_col = grapheme_display_width(emoji).saturating_sub(1);
        let text = extract_selected_text(&snap, (0, y), (end_col, y));
        assert_eq!(text, emoji);
    }

    #[test]
    fn partial_wide_glyph_cell_includes_leading_symbol() {
        let row = text_to_cell_row("AB界CD", 10);
        let ui = row.iter().position(|s| s.as_str() == "界").unwrap();
        let only_trailing_cell = extract_row_cell_range(&row, ui + 1, ui + 1);
        assert_eq!(only_trailing_cell, "界");
    }

    #[test]
    fn multi_line_selection_respects_buffer_origin() {
        let snap = snapshot_from_frame(10, 4, |f| {
            let buf = f.buffer_mut();
            buf.set_string(0, 1, "line1", ratatui::style::Style::default());
            buf.set_string(0, 2, "line2", ratatui::style::Style::default());
        });
        let text = extract_selected_text(&snap, (0, 1), (4, 2));
        assert_eq!(text, "line1\nline2");
    }

    #[test]
    fn truncate_display_width_respects_cjk_emoji_and_widths() {
        let mixed = format!("{}日本語テスト👩‍💻{}", "a".repeat(30), "b".repeat(120));
        for cols in [10usize, 60, 80, 100, 120, 140] {
            let out = truncate_display_width(&mixed, cols);
            let w = display_width_str(&out);
            assert!(w <= cols, "width {w} exceeded max_cols {cols} for {out:?}");
            assert!(out.ends_with('…'));
        }
        assert_eq!(truncate_display_width("hello", 10), "hello");
        assert_eq!(truncate_display_width("日本語", 4), "日…");
        assert_eq!(truncate_display_width("cafe\u{0301}!", 5), "cafe\u{0301}!");
    }
}
