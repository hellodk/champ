//! Zero-dependency terminal clipboard helper (native OS helpers + OSC 52) and transcript copy extractors.

use std::io::{self, Write};
use std::process::{Command, Stdio};

use super::state::{TranscriptItem, TranscriptKind};

const B64_TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Which backend handled a clipboard write.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClipboardMethod {
    Native,
    Osc52,
}

/// Environment snapshot used to pick a clipboard backend without touching globals.
#[derive(Debug, Clone, Default)]
pub struct ClipboardEnv<'a> {
    pub os: &'a str,
    pub tmux: bool,
    pub screen: bool,
    pub remote: bool,
    pub wayland_display: Option<&'a str>,
    pub x11_display: Option<&'a str>,
}

/// Selected clipboard strategy for the current terminal session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClipboardTarget {
    Native(Vec<(&'static str, &'static [&'static str])>),
    Osc52 { tmux: bool, screen: bool },
}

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
/// Redacts secret-like substrings before placing text on the clipboard.
pub fn format_osc52(text: &str) -> String {
    let scrubbed = crate::security::scrub_secrets_unbounded(text);
    let b64 = encode_base64(scrubbed.as_bytes());
    format!("\x1b]52;c;{b64}\x07")
}

/// Formats an OSC 52 sequence, wrapping in tmux/screen DCS passthrough when needed.
pub fn format_osc52_for_terminal(text: &str, tmux: bool, screen: bool) -> String {
    let osc = format_osc52(text);
    if tmux {
        format!("\x1bPtmux;\x1b{osc}\x1b\\")
    } else if screen {
        format!("\x1bP{osc}\x1b\\")
    } else {
        osc
    }
}

/// Chooses between native OS clipboard helpers and OSC 52 for the given environment.
///
/// Remote (SSH), tmux, and screen sessions use OSC 52 so the copy reaches the
/// attaching terminal rather than a remote/unattached clipboard.
pub fn choose_clipboard_target(env: &ClipboardEnv<'_>) -> ClipboardTarget {
    if env.remote || env.tmux || env.screen {
        return ClipboardTarget::Osc52 {
            tmux: env.tmux,
            screen: env.screen,
        };
    }
    match env.os {
        "macos" => ClipboardTarget::Native(vec![("pbcopy", &[])]),
        "windows" => ClipboardTarget::Native(vec![("clip.exe", &[])]),
        "linux" => {
            let mut candidates: Vec<(&'static str, &'static [&'static str])> = Vec::new();
            if env.wayland_display.is_some_and(|v| !v.is_empty()) {
                candidates.push(("wl-copy", &[]));
            }
            if env.x11_display.is_some_and(|v| !v.is_empty()) {
                candidates.push(("xclip", &["-selection", "clipboard"]));
                candidates.push(("xsel", &["--clipboard", "--input"]));
            }
            if candidates.is_empty() {
                ClipboardTarget::Osc52 {
                    tmux: false,
                    screen: false,
                }
            } else {
                ClipboardTarget::Native(candidates)
            }
        }
        _ => ClipboardTarget::Osc52 {
            tmux: false,
            screen: false,
        },
    }
}

fn current_mux_flags() -> (bool, bool) {
    let tmux = std::env::var_os("TMUX").is_some_and(|v| !v.is_empty());
    let screen = std::env::var_os("STY").is_some_and(|v| !v.is_empty());
    (tmux, screen)
}

fn is_remote_session() -> bool {
    ["SSH_TTY", "SSH_CONNECTION", "SSH_CLIENT"]
        .iter()
        .any(|key| std::env::var_os(key).is_some_and(|v| !v.is_empty()))
}

fn try_native_clipboard(candidates: &[(&str, &[&str])], text: &str) -> bool {
    for &(cmd, args) in candidates {
        let mut child = match Command::new(cmd)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        {
            Ok(c) => c,
            Err(_) => continue,
        };
        let wrote = child.stdin.take().is_some_and(|mut stdin| {
            stdin.write_all(text.as_bytes()).is_ok()
        });
        if wrote && child.wait().is_ok_and(|s| s.success()) {
            return true;
        }
    }
    false
}

/// Writes an OSC 52 escape sequence to stdout to copy `text` to the terminal clipboard.
pub fn copy_osc52(text: &str) -> io::Result<()> {
    let (tmux, screen) = current_mux_flags();
    let seq = format_osc52_for_terminal(text, tmux, screen);
    let mut stdout = io::stdout().lock();
    stdout.write_all(seq.as_bytes())?;
    stdout.flush()
}

/// Copies `text` using a native OS clipboard helper when local, falling back to OSC 52.
pub fn copy_to_clipboard(text: &str) -> io::Result<ClipboardMethod> {
    let text = crate::security::scrub_secrets_unbounded(text);
    let (tmux, screen) = current_mux_flags();
    let wayland = std::env::var("WAYLAND_DISPLAY").ok();
    let display = std::env::var("DISPLAY").ok();
    let target = choose_clipboard_target(&ClipboardEnv {
        os: std::env::consts::OS,
        tmux,
        screen,
        remote: is_remote_session(),
        wayland_display: wayland.as_deref(),
        x11_display: display.as_deref(),
    });
    if let ClipboardTarget::Native(candidates) = target {
        if try_native_clipboard(&candidates, &text) {
            return Ok(ClipboardMethod::Native);
        }
    }
    copy_osc52(&text)?;
    Ok(ClipboardMethod::Osc52)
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
        let secret_seq = format_osc52("key=sk-ant-abcdefghijk123456");
        let expected_scrubbed = format_osc52("key=[REDACTED]");
        assert_eq!(secret_seq, expected_scrubbed);
    }

    #[test]
    fn wraps_osc52_for_tmux_and_screen() {
        assert_eq!(
            format_osc52_for_terminal("hi", false, false),
            "\x1b]52;c;aGk=\x07"
        );
        assert_eq!(
            format_osc52_for_terminal("hi", true, false),
            "\x1bPtmux;\x1b\x1b]52;c;aGk=\x07\x1b\\"
        );
        assert_eq!(
            format_osc52_for_terminal("hi", false, true),
            "\x1bP\x1b]52;c;aGk=\x07\x1b\\"
        );
    }

    #[test]
    fn chooses_native_clipboard_locally_and_osc52_remotely() {
        let linux_x11 = choose_clipboard_target(&ClipboardEnv {
            os: "linux",
            x11_display: Some(":0"),
            ..Default::default()
        });
        assert_eq!(
            linux_x11,
            ClipboardTarget::Native(vec![
                ("xclip", &["-selection", "clipboard"][..]),
                ("xsel", &["--clipboard", "--input"][..]),
            ])
        );

        let linux_wayland = choose_clipboard_target(&ClipboardEnv {
            os: "linux",
            wayland_display: Some("wayland-0"),
            x11_display: Some(":0"),
            ..Default::default()
        });
        assert_eq!(
            linux_wayland,
            ClipboardTarget::Native(vec![
                ("wl-copy", &[][..]),
                ("xclip", &["-selection", "clipboard"][..]),
                ("xsel", &["--clipboard", "--input"][..]),
            ])
        );

        let mac = choose_clipboard_target(&ClipboardEnv {
            os: "macos",
            ..Default::default()
        });
        assert_eq!(mac, ClipboardTarget::Native(vec![("pbcopy", &[][..])]));

        let win = choose_clipboard_target(&ClipboardEnv {
            os: "windows",
            ..Default::default()
        });
        assert_eq!(win, ClipboardTarget::Native(vec![("clip.exe", &[][..])]));

        let remote = choose_clipboard_target(&ClipboardEnv {
            os: "linux",
            remote: true,
            x11_display: Some(":0"),
            ..Default::default()
        });
        assert_eq!(
            remote,
            ClipboardTarget::Osc52 {
                tmux: false,
                screen: false,
            }
        );

        let tmux = choose_clipboard_target(&ClipboardEnv {
            os: "linux",
            tmux: true,
            x11_display: Some(":0"),
            ..Default::default()
        });
        assert_eq!(
            tmux,
            ClipboardTarget::Osc52 {
                tmux: true,
                screen: false,
            }
        );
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
