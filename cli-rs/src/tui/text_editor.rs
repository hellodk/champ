//! Reusable single-line terminal text editor (grapheme- and width-aware).
//!
//! Used by onboarding, endpoint editing, and model catalogue CRUD fields so
//! cursor navigation, selection, replacement, safe paste, Unicode/wide-glyph
//! handling, and secret masking live in one tested place.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::text::Span;
use std::fmt;
use unicode_segmentation::UnicodeSegmentation;

/// Default maximum byte length accepted on paste into a single-line field.
pub const DEFAULT_MAX_PASTE_BYTES: usize = 4096;

/// Display slices for rendering a single-line editor with optional selection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditorDisplayParts {
    /// Text (or mask bullets) before the selection / cursor.
    pub before: String,
    /// Currently selected text (or mask bullets), empty when no selection.
    pub selected: String,
    /// Text (or mask bullets) after the selection / cursor.
    pub after: String,
    /// Terminal display-column width of `before` (for cursor positioning).
    pub cursor_col: u16,
    /// Whether the displayed text is masked (secret mode active).
    pub is_masked: bool,
}

/// Reusable single-line editor with grapheme-aware cursor, selection, safe
/// paste, and optional secret masking.
#[derive(Clone, PartialEq, Eq)]
pub struct SingleLineEditor {
    buffer: String,
    /// Byte index into `buffer`, always on a grapheme cluster boundary.
    cursor: usize,
    /// Selection anchor byte index, if a selection is active.
    selection_anchor: Option<usize>,
    /// Mask displayed characters with bullets and redact `Debug` output.
    masked: bool,
    /// When `masked` is true, allow values prefixed with `env:` to render
    /// in plain text so users can see environment variable references.
    allow_env_prefix_plain: bool,
    /// Maximum byte length allowed for pasted content.
    max_paste_bytes: usize,
}

impl fmt::Debug for SingleLineEditor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut st = f.debug_struct("SingleLineEditor");
        if self.masked && !self.shows_plain_env_ref() {
            st.field("buffer", &"<redacted>");
            st.field("len_chars", &self.buffer.graphemes(true).count());
        } else {
            st.field("buffer", &self.buffer);
        }
        st.field("cursor", &self.cursor)
            .field("has_selection", &self.selection_anchor.is_some())
            .field("masked", &self.masked)
            .finish()
    }
}

impl Default for SingleLineEditor {
    fn default() -> Self {
        Self::new("")
    }
}

impl SingleLineEditor {
    pub fn new(initial: impl Into<String>) -> Self {
        let buffer = initial.into();
        let cursor = buffer.len();
        Self {
            buffer,
            cursor,
            selection_anchor: None,
            masked: false,
            allow_env_prefix_plain: false,
            max_paste_bytes: DEFAULT_MAX_PASTE_BYTES,
        }
    }

    pub fn new_secret(initial: impl Into<String>) -> Self {
        let mut ed = Self::new(initial);
        ed.masked = true;
        ed.allow_env_prefix_plain = true;
        ed
    }

    pub fn with_max_paste_bytes(mut self, max_bytes: usize) -> Self {
        self.max_paste_bytes = max_bytes.max(1);
        self
    }

    pub fn text(&self) -> &str {
        &self.buffer
    }

    pub fn cursor(&self) -> usize {
        self.clamp_to_grapheme_boundary(self.cursor)
    }

    pub fn is_empty(&self) -> bool {
        self.buffer.is_empty()
    }

    pub fn is_masked(&self) -> bool {
        self.masked
    }

    pub fn has_selection(&self) -> bool {
        self.selection_range().is_some()
    }

    pub fn selection_range(&self) -> Option<(usize, usize)> {
        let anchor = self.selection_anchor?;
        let a = self.clamp_to_grapheme_boundary(anchor);
        let b = self.cursor();
        if a == b {
            None
        } else if a < b {
            Some((a, b))
        } else {
            Some((b, a))
        }
    }

    pub fn selected_text(&self) -> &str {
        match self.selection_range() {
            Some((start, end)) => &self.buffer[start..end],
            None => "",
        }
    }

    pub fn set_text(&mut self, text: impl Into<String>) {
        self.buffer = text.into();
        self.cursor = self.buffer.len();
        self.selection_anchor = None;
    }

    pub fn clear(&mut self) {
        self.buffer.clear();
        self.cursor = 0;
        self.selection_anchor = None;
    }

    pub fn set_cursor(&mut self, byte_pos: usize) {
        self.cursor = self.clamp_to_grapheme_boundary(byte_pos);
        self.selection_anchor = None;
    }

    pub fn select_all(&mut self) {
        if self.buffer.is_empty() {
            self.selection_anchor = None;
            self.cursor = 0;
        } else {
            self.selection_anchor = Some(0);
            self.cursor = self.buffer.len();
        }
    }

    pub fn move_left(&mut self) {
        if let Some((start, _)) = self.selection_range() {
            self.cursor = start;
            self.selection_anchor = None;
            return;
        }
        self.cursor = self.prev_grapheme_boundary(self.cursor());
        self.selection_anchor = None;
    }

    pub fn move_right(&mut self) {
        if let Some((_, end)) = self.selection_range() {
            self.cursor = end;
            self.selection_anchor = None;
            return;
        }
        self.cursor = self.next_grapheme_boundary(self.cursor());
        self.selection_anchor = None;
    }

    pub fn move_home(&mut self) {
        self.cursor = 0;
        self.selection_anchor = None;
    }

    pub fn move_end(&mut self) {
        self.cursor = self.buffer.len();
        self.selection_anchor = None;
    }

    pub fn move_left_select(&mut self) {
        let cur = self.cursor();
        if self.selection_anchor.is_none() {
            self.selection_anchor = Some(cur);
        }
        self.cursor = self.prev_grapheme_boundary(cur);
        if self.selection_anchor == Some(self.cursor) {
            self.selection_anchor = None;
        }
    }

    pub fn move_right_select(&mut self) {
        let cur = self.cursor();
        if self.selection_anchor.is_none() {
            self.selection_anchor = Some(cur);
        }
        self.cursor = self.next_grapheme_boundary(cur);
        if self.selection_anchor == Some(self.cursor) {
            self.selection_anchor = None;
        }
    }

    pub fn select_home(&mut self) {
        if self.selection_anchor.is_none() {
            self.selection_anchor = Some(self.cursor());
        }
        self.cursor = 0;
        if self.selection_anchor == Some(self.cursor) {
            self.selection_anchor = None;
        }
    }

    pub fn select_end(&mut self) {
        if self.selection_anchor.is_none() {
            self.selection_anchor = Some(self.cursor());
        }
        self.cursor = self.buffer.len();
        if self.selection_anchor == Some(self.cursor) {
            self.selection_anchor = None;
        }
    }

    pub fn insert_char(&mut self, c: char) {
        if c.is_control() {
            return;
        }
        self.delete_selection();
        let pos = self.cursor();
        self.buffer.insert(pos, c);
        self.cursor = pos + c.len_utf8();
    }

    /// Safely paste text into a single-line field: strips control characters,
    /// replaces CR/LF/TAB with spaces (or drops them for secret fields), and
    /// bounds inserted size to `max_paste_bytes` on a UTF-8 char boundary.
    pub fn insert_paste(&mut self, raw: &str) {
        let sanitized: String = raw
            .chars()
            .filter_map(|c| match c {
                '\r' | '\n' | '\t' => {
                    if self.masked {
                        None
                    } else {
                        Some(' ')
                    }
                }
                c if c.is_control() => None,
                c => Some(c),
            })
            .collect();
        let bounded = truncate_utf8_bytes(&sanitized, self.max_paste_bytes);
        if bounded.is_empty() {
            return;
        }
        self.delete_selection();
        let pos = self.cursor();
        self.buffer.insert_str(pos, bounded);
        self.cursor = pos + bounded.len();
    }

    pub fn backspace(&mut self) {
        if self.delete_selection() {
            return;
        }
        let cur = self.cursor();
        if cur == 0 {
            return;
        }
        let prev = self.prev_grapheme_boundary(cur);
        self.buffer.drain(prev..cur);
        self.cursor = prev;
    }

    pub fn delete(&mut self) {
        if self.delete_selection() {
            return;
        }
        let cur = self.cursor();
        if cur >= self.buffer.len() {
            return;
        }
        let next = self.next_grapheme_boundary(cur);
        self.buffer.drain(cur..next);
        self.cursor = cur;
    }

    /// Handle standard single-line editing key events. Returns `true` if the
    /// key event was consumed by the editor.
    pub fn handle_key(&mut self, key: KeyEvent) -> bool {
        let shift = key.modifiers.contains(KeyModifiers::SHIFT);
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);

        match key.code {
            KeyCode::Left if shift => {
                self.move_left_select();
                true
            }
            KeyCode::Right if shift => {
                self.move_right_select();
                true
            }
            KeyCode::Home if shift => {
                self.select_home();
                true
            }
            KeyCode::End if shift => {
                self.select_end();
                true
            }
            KeyCode::Left => {
                self.move_left();
                true
            }
            KeyCode::Right => {
                self.move_right();
                true
            }
            KeyCode::Home => {
                self.move_home();
                true
            }
            KeyCode::End => {
                self.move_end();
                true
            }
            KeyCode::Backspace => {
                self.backspace();
                true
            }
            KeyCode::Delete => {
                self.delete();
                true
            }
            KeyCode::Char('a') if ctrl && !alt => {
                self.select_all();
                true
            }
            KeyCode::Char('u') if ctrl && !alt => {
                self.clear();
                true
            }
            KeyCode::Char(c) if !ctrl && !alt => {
                self.insert_char(c);
                true
            }
            _ => false,
        }
    }

    /// Produce masked/plain display slices and cursor display column width.
    pub fn display_parts(&self) -> EditorDisplayParts {
        let is_masked = self.masked && !self.shows_plain_env_ref();
        let cur = self.cursor();
        let (raw_before, raw_selected, raw_after) = if let Some((s, e)) = self.selection_range() {
            (&self.buffer[..s], &self.buffer[s..e], &self.buffer[e..])
        } else {
            (&self.buffer[..cur], "", &self.buffer[cur..])
        };

        let (before, selected, after) = if is_masked {
            (
                mask_graphemes(raw_before),
                mask_graphemes(raw_selected),
                mask_graphemes(raw_after),
            )
        } else {
            (
                raw_before.to_string(),
                raw_selected.to_string(),
                raw_after.to_string(),
            )
        };

        let cursor_col = display_width(&before).saturating_add(
            if self.selection_range().is_some() && cur > self.selection_anchor.unwrap_or(cur) {
                display_width(&selected)
            } else {
                0
            },
        );

        EditorDisplayParts {
            before,
            selected,
            after,
            cursor_col,
            is_masked,
        }
    }

    /// Render-safe value string (never exposes raw secrets when masked).
    pub fn display_text(&self) -> String {
        let p = self.display_parts();
        format!("{}{}{}", p.before, p.selected, p.after)
    }

    fn shows_plain_env_ref(&self) -> bool {
        self.allow_env_prefix_plain && self.buffer.trim_start().starts_with("env:")
    }

    fn delete_selection(&mut self) -> bool {
        let Some((start, end)) = self.selection_range() else {
            return false;
        };
        self.buffer.drain(start..end);
        self.cursor = start;
        self.selection_anchor = None;
        true
    }

    fn clamp_to_grapheme_boundary(&self, pos: usize) -> usize {
        let pos = pos.min(self.buffer.len());
        let mut last = 0usize;
        for (idx, _) in self.buffer.grapheme_indices(true) {
            if idx == pos {
                return idx;
            }
            if idx > pos {
                return last;
            }
            last = idx;
        }
        if pos >= self.buffer.len() {
            self.buffer.len()
        } else {
            last
        }
    }

    fn prev_grapheme_boundary(&self, pos: usize) -> usize {
        let pos = pos.min(self.buffer.len());
        let mut prev = 0usize;
        for (idx, _) in self.buffer.grapheme_indices(true) {
            if idx >= pos {
                return prev;
            }
            prev = idx;
        }
        prev
    }

    fn next_grapheme_boundary(&self, pos: usize) -> usize {
        let pos = pos.min(self.buffer.len());
        for (idx, g) in self.buffer.grapheme_indices(true) {
            if idx == pos {
                return idx + g.len();
            }
            if idx > pos {
                return idx;
            }
        }
        self.buffer.len()
    }
}

fn mask_graphemes(s: &str) -> String {
    "•".repeat(s.graphemes(true).count())
}

fn display_width(s: &str) -> u16 {
    Span::raw(s).width() as u16
}

fn truncate_utf8_bytes(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn shift_key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::SHIFT)
    }

    fn ctrl_key(c: char) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL)
    }

    #[test]
    fn cursor_aware_insert_delete_home_end() {
        let mut ed = SingleLineEditor::new("http://localhost:11434");
        ed.handle_key(key(KeyCode::Home));
        assert_eq!(ed.cursor(), 0);
        ed.handle_key(key(KeyCode::Delete));
        assert_eq!(ed.text(), "ttp://localhost:11434");
        ed.handle_key(key(KeyCode::Char('h')));
        assert_eq!(ed.text(), "http://localhost:11434");

        ed.handle_key(key(KeyCode::End));
        ed.handle_key(key(KeyCode::Left));
        ed.handle_key(key(KeyCode::Backspace));
        assert_eq!(ed.text(), "http://localhost:1144");
        ed.handle_key(key(KeyCode::Char('3')));
        assert_eq!(ed.text(), "http://localhost:11434");
    }

    #[test]
    fn selection_and_replacement() {
        let mut ed = SingleLineEditor::new("qwen2.5-coder");
        ed.handle_key(ctrl_key('a'));
        assert_eq!(ed.selected_text(), "qwen2.5-coder");
        ed.handle_key(key(KeyCode::Char('g')));
        assert_eq!(ed.text(), "g");
        assert!(!ed.has_selection());

        ed.set_text("abcdef");
        ed.move_home();
        ed.handle_key(shift_key(KeyCode::Right));
        ed.handle_key(shift_key(KeyCode::Right));
        assert_eq!(ed.selected_text(), "ab");
        ed.insert_paste("XY");
        assert_eq!(ed.text(), "XYcdef");
    }

    #[test]
    fn unicode_combining_cjk_and_zwj_emoji_graphemes() {
        let mut ed = SingleLineEditor::new("a界e\u{0301}👩‍💻z");
        let p = ed.display_parts();
        assert!(
            p.cursor_col >= 7,
            "expected wide display width, got {}",
            p.cursor_col
        );

        ed.move_end();
        ed.move_left(); // before 'z'
        ed.backspace(); // removes entire ZWJ emoji cluster
        assert_eq!(ed.text(), "a界e\u{0301}z");

        ed.backspace(); // removes combining cluster é atomically
        assert_eq!(ed.text(), "a界z");

        ed.backspace(); // removes CJK wide char 界
        assert_eq!(ed.text(), "az");
        assert_eq!(ed.display_parts().cursor_col, 1);
    }

    #[test]
    fn safe_paste_sanitizes_and_bounds_length() {
        let mut ed = SingleLineEditor::new("").with_max_paste_bytes(10);
        ed.insert_paste("ab\ncd\r\tefghijklmno\x1b");
        assert!(!ed.text().contains('\n'));
        assert!(!ed.text().contains('\x1b'));
        assert!(ed.text().len() <= 10);
    }

    #[test]
    fn secret_editor_masks_display_and_redacts_debug() {
        let secret = "sk-live-super-secret-value-123456";
        let ed = SingleLineEditor::new_secret(secret);
        let disp = ed.display_text();
        assert!(!disp.contains("sk-live"));
        assert!(disp.chars().all(|c| c == '•'));
        let dbg = format!("{ed:?}");
        assert!(!dbg.contains("sk-live"));
        assert!(dbg.contains("<redacted>"));

        let env_ed = SingleLineEditor::new_secret("env:OPENAI_API_KEY");
        assert_eq!(env_ed.display_text(), "env:OPENAI_API_KEY");
        assert!(!env_ed.display_parts().is_masked);
    }
}
