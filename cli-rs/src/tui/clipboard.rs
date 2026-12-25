//! Zero-dependency OSC 52 terminal clipboard helper and transcript copy extractors.

use std::io::{self, Write};

use super::state::{TranscriptItem, TranscriptKind};

const B64_TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Encodes bytes as standard RFC 4648 base64 with `=` padding.
pub fn encode_base64(input: &[u8]) -> String {
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(B64_TABLE[((n >> 18) & 0x3f) as usize] as char);
        out.push(B64_TABLE[((n >> 12) & 0x3f) as usize] as char);
        if chunk.len() > 1 {
            out.push(B64_TABLE[((n >> 6) & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(B64_TABLE[(n & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

/// Formats an OSC 52 clipboard write escape sequence (works locally and over SSH).
pub fn format_osc52(text: &str) -> String {
    let b64 = encode_base64(text.as_bytes());
    format!("\x1b]52;c;{b64}\x07")
}

/// Writes an OSC 52 escape sequence to stdout to copy `text` to the terminal clipboard.
pub fn copy_osc52(text: &str) -> io::Result<()> {
    let seq = format_osc52(text);
    let mut stdout = io::stdout().lock();
    stdout.write_all(seq.as_bytes())?;
    stdout.flush()
}

/// Returns the text of the most recent assistant message in `transcript`.
pub fn last_assistant_text(transcript: &[TranscriptItem]) -> Option<&str> {
    transcript
        .iter()
        .rev()
        .find(|item| item.kind == TranscriptKind::Assistant && !item.text.trim().is_empty())
        .map(|item| item.text.as_str())
}

/// Extracts the body of the last fenced code block (``` ... ```) from markdown text.
pub fn extract_last_fenced_code_block(markdown: &str) -> Option<String> {
    let mut in_fence = false;
    let mut current: Vec<&str> = Vec::new();
    let mut last_block: Option<String> = None;

    for line in markdown.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") {
            if in_fence {
                last_block = Some(current.join("\n"));
                current.clear();
                in_fence = false;
            } else {
                current.clear();
                in_fence = true;
            }
        } else if in_fence {
            current.push(line);
        }
    }
    last_block
}

/// Evaluates `CHAMP_TUI_MOUSE` (`0`/`false`/`off`/`no` disables mouse capture at startup).
pub fn mouse_enabled_from_value(raw: Option<&str>) -> bool {
    !matches!(
        raw.map(|s| s.trim().to_ascii_lowercase()).as_deref(),
        Some("0") | Some("false") | Some("off") | Some("no")
    )
}

pub fn mouse_enabled_from_env() -> bool {
    let raw = std::env::var("CHAMP_TUI_MOUSE").ok();
    mouse_enabled_from_value(raw.as_deref())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_osc52_with_valid_base64() {
        assert_eq!(encode_base64(b""), "");
        assert_eq!(encode_base64(b"f"), "Zg==");
        assert_eq!(encode_base64(b"fo"), "Zm8=");
        assert_eq!(encode_base64(b"foo"), "Zm9v");
        assert_eq!(format_osc52("hello"), "\x1b]52;c;aGVsbG8=\x07");
    }

    #[test]
    fn extracts_last_fenced_code_block() {
        let md = "Intro\n```rust\nfn a() {}\n```\nMiddle\n```sh\necho hi\n```\nEnd";
        assert_eq!(
            extract_last_fenced_code_block(md).as_deref(),
            Some("echo hi")
        );
        assert_eq!(extract_last_fenced_code_block("no code blocks"), None);
    }

    #[test]
    fn parses_mouse_env_flag() {
        assert!(mouse_enabled_from_value(None));
        assert!(mouse_enabled_from_value(Some("1")));
        assert!(mouse_enabled_from_value(Some("on")));
        assert!(!mouse_enabled_from_value(Some("0")));
        assert!(!mouse_enabled_from_value(Some("false")));
        assert!(!mouse_enabled_from_value(Some("off")));
    }
}
