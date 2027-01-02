//! Multimodal image attachment support (validation, MIME detection, zero-dep Base64).
//!
//! Used by CLI `--image`, `@path/to/image.{png,jpg,jpeg,gif,webp}` prompt mentions,
//! TUI image path paste detection, and Anthropic/OpenAI/Gemini vision payload builders.

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

/// Maximum image file size allowed per attachment (10 MiB).
pub const MAX_IMAGE_BYTES: usize = 10 * 1024 * 1024;

/// Maximum number of image attachments per single user message.
pub const MAX_IMAGES_PER_MESSAGE: usize = 8;

/// Validated, base64-encoded image ready for multimodal LLM payloads.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImageAttachment {
    pub path: String,
    pub media_type: String,
    pub data_base64: String,
    pub byte_len: usize,
}

impl ImageAttachment {
    pub fn to_message_value(&self) -> Value {
        json!({
            "path": self.path,
            "media_type": self.media_type,
            "data": self.data_base64,
            "byte_len": self.byte_len,
        })
    }

    pub fn from_message_value(v: &Value) -> Option<Self> {
        let media_type = v.get("media_type")?.as_str()?.to_string();
        let data_base64 = v.get("data")?.as_str()?.to_string();
        if media_type.is_empty() || data_base64.is_empty() {
            return None;
        }
        let path = v
            .get("path")
            .and_then(|p| p.as_str())
            .unwrap_or("image")
            .to_string();
        let byte_len = v
            .get("byte_len")
            .and_then(|n| n.as_u64())
            .map(|n| n as usize)
            .unwrap_or_else(|| (data_base64.len() * 3) / 4);
        Some(Self {
            path,
            media_type,
            data_base64,
            byte_len,
        })
    }
}

/// Zero-dependency RFC 4648 standard Base64 encoder.
pub fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0];
        let b1 = *chunk.get(1).unwrap_or(&0);
        let b2 = *chunk.get(2).unwrap_or(&0);
        let triple = ((b0 as u32) << 16) | ((b1 as u32) << 8) | (b2 as u32);
        out.push(TABLE[((triple >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3F) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((triple >> 6) & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(triple & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

/// Map supported image file extensions to canonical MIME types.
pub fn detect_image_mime_from_extension(path: &Path) -> Option<&'static str> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    match ext.as_str() {
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "gif" => Some("image/gif"),
        "webp" => Some("image/webp"),
        _ => None,
    }
}

/// Detect canonical image MIME type from file magic bytes.
pub fn detect_image_mime_from_bytes(bytes: &[u8]) -> Option<&'static str> {
    if bytes.len() >= 8 && bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        return Some("image/png");
    }
    if bytes.len() >= 3 && bytes[0] == 0xFF && bytes[1] == 0xD8 && bytes[2] == 0xFF {
        return Some("image/jpeg");
    }
    if bytes.len() >= 6 && (bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a")) {
        return Some("image/gif");
    }
    if bytes.len() >= 12 && bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WEBP" {
        return Some("image/webp");
    }
    None
}

/// Returns `true` when `path` has a supported image extension (`.png`, `.jpg`, `.jpeg`, `.gif`, `.webp`).
pub fn is_image_path(path: &str) -> bool {
    detect_image_mime_from_extension(Path::new(path)).is_some()
}

/// Read, validate MIME type + size cap (10 MiB), and base64-encode an image file.
pub fn load_image_attachment(path: &Path) -> Result<ImageAttachment, String> {
    let display = path.display().to_string();
    let meta = fs::metadata(path).map_err(|e| format!("cannot read image '{display}': {e}"))?;
    if !meta.is_file() {
        return Err(format!("image path '{display}' is not a regular file"));
    }
    let len = meta.len() as usize;
    if len == 0 {
        return Err(format!("image '{display}' is empty"));
    }
    if len > MAX_IMAGE_BYTES {
        return Err(format!(
            "image '{display}' exceeds {} MiB limit ({} bytes)",
            MAX_IMAGE_BYTES / (1024 * 1024),
            len
        ));
    }
    let bytes = fs::read(path).map_err(|e| format!("failed to read image '{display}': {e}"))?;
    if bytes.len() > MAX_IMAGE_BYTES {
        return Err(format!(
            "image '{display}' exceeds {} MiB limit",
            MAX_IMAGE_BYTES / (1024 * 1024)
        ));
    }
    let detected = detect_image_mime_from_bytes(&bytes).ok_or_else(|| {
        format!(
            "unsupported or unrecognized image format for '{display}' (supported: PNG, JPEG, GIF, WebP)"
        )
    })?;
    if let Some(ext_mime) = detect_image_mime_from_extension(path) {
        if ext_mime != detected {
            return Err(format!(
                "image '{display}' extension suggests {ext_mime} but file header is {detected}"
            ));
        }
    }
    Ok(ImageAttachment {
        path: display,
        media_type: detected.to_string(),
        data_base64: base64_encode(&bytes),
        byte_len: bytes.len(),
    })
}

/// Load an image path either directly (if absolute) or resolved relative to `workspace`.
pub fn load_image_attachment_in_workspace(
    workspace: &Path,
    raw_path: &str,
) -> Result<ImageAttachment, String> {
    let trimmed = raw_path.trim();
    let p = Path::new(trimmed);
    let candidate: PathBuf = if p.is_absolute() {
        p.to_path_buf()
    } else {
        workspace.join(p)
    };
    let mut att = load_image_attachment(&candidate)?;
    att.path = trimmed.to_string();
    Ok(att)
}

/// Extract `@path/to/image.{png,jpg,jpeg,gif,webp}` mentions from a user prompt.
pub fn extract_at_image_mentions(prompt: &str) -> Vec<String> {
    let mut out = Vec::new();
    for raw_tok in prompt.split_whitespace() {
        let cleaned = raw_tok.trim_start_matches(['(', '[', '"', '\'']);
        let Some(rest) = cleaned.strip_prefix('@') else {
            continue;
        };
        let trimmed = rest.trim_end_matches(|c: char| {
            matches!(c, ',' | ';' | ')' | ']' | '}' | '"' | '\'' | '?' | '!' | '.')
        });
        if trimmed.is_empty() || !is_image_path(trimmed) {
            continue;
        }
        let s = trimmed.to_string();
        if !out.contains(&s) {
            out.push(s);
        }
    }
    out
}

/// Detect whether pasted clipboard text is a single path (or `file://` URI) pointing to
/// an existing image file. Returns a workspace-relative path when inside `workspace`, or
/// the normalized path otherwise.
pub fn detect_pasted_image_path(raw: &str, workspace: &Path) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.contains('\n') {
        return None;
    }
    let unquoted = trimmed
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .or_else(|| trimmed.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')))
        .unwrap_or(trimmed)
        .trim();
    let candidate_str = unquoted.strip_prefix("file://").unwrap_or(unquoted);
    if !is_image_path(candidate_str) {
        return None;
    }
    let p = Path::new(candidate_str);
    let resolved = if p.is_absolute() {
        p.to_path_buf()
    } else {
        workspace.join(p)
    };
    if !resolved.is_file() {
        return None;
    }
    if let (Ok(ws_canon), Ok(res_canon)) = (workspace.canonicalize(), resolved.canonicalize()) {
        if let Ok(rel) = res_canon.strip_prefix(&ws_canon) {
            return Some(rel.to_string_lossy().replace('\\', "/"));
        }
    }
    Some(candidate_str.to_string())
}

/// Extract normalized image attachments embedded in a user message (`_images` array).
pub fn extract_message_images(msg: &Value) -> Vec<ImageAttachment> {
    msg.get("_images")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(ImageAttachment::from_message_value)
                .take(MAX_IMAGES_PER_MESSAGE)
                .collect()
        })
        .unwrap_or_default()
}

/// Human-readable fallback notice when the active model does not support vision.
pub fn vision_fallback_notice(model: &str, images: &[ImageAttachment]) -> String {
    let names: Vec<String> = images
        .iter()
        .map(|img| format!("{} ({}, {} bytes)", img.path, img.media_type, img.byte_len))
        .collect();
    format!(
        "[Image attachment omitted: model '{model}' does not advertise vision support — {}]",
        names.join(", ")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const TINY_PNG: &[u8] = &[
        0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, b'I', b'H', b'D',
        b'R',
    ];

    #[test]
    fn base64_matches_rfc4648_vectors() {
        assert_eq!(base64_encode(b""), "");
        assert_eq!(base64_encode(b"f"), "Zg==");
        assert_eq!(base64_encode(b"fo"), "Zm8=");
        assert_eq!(base64_encode(b"foo"), "Zm9v");
        assert_eq!(base64_encode(b"foob"), "Zm9vYg==");
        assert_eq!(base64_encode(b"fooba"), "Zm9vYmE=");
        assert_eq!(base64_encode(b"foobar"), "Zm9vYmFy");
    }

    #[test]
    fn validates_mime_magic_bytes_and_size_cap() {
        let dir = std::env::temp_dir().join(format!("champ-mm-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let png_path = dir.join("screen.png");
        fs::write(&png_path, TINY_PNG).unwrap();
        let att = load_image_attachment(&png_path).unwrap();
        assert_eq!(att.media_type, "image/png");
        assert_eq!(att.data_base64, base64_encode(TINY_PNG));
        assert_eq!(att.byte_len, TINY_PNG.len());

        // Mismatched magic bytes must be rejected
        let fake_png = dir.join("fake.png");
        fs::write(&fake_png, b"not a png file").unwrap();
        assert!(load_image_attachment(&fake_png).is_err());

        // Extension mismatch must be rejected
        let wrong_ext = dir.join("actually_png.jpg");
        fs::write(&wrong_ext, TINY_PNG).unwrap();
        assert!(load_image_attachment(&wrong_ext).is_err());

        // WebP magic detection
        let webp_path = dir.join("hero.webp");
        fs::write(&webp_path, b"RIFF\x12\x00\x00\x00WEBPVP8 ").unwrap();
        assert_eq!(
            load_image_attachment(&webp_path).unwrap().media_type,
            "image/webp"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn extracts_at_image_mentions_and_detects_pasted_paths() {
        let mentions = extract_at_image_mentions(
            "Compare @docs/shot.png with @assets/ui.webp, and inspect @src/main.rs.",
        );
        assert_eq!(mentions, vec!["docs/shot.png", "assets/ui.webp"]);

        let dir = std::env::temp_dir().join(format!("champ-mm-paste-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("img")).unwrap();
        let p = dir.join("img/clip.png");
        fs::write(&p, TINY_PNG).unwrap();

        assert_eq!(
            detect_pasted_image_path(&format!("'{}'", p.display()), &dir).as_deref(),
            Some("img/clip.png")
        );
        assert_eq!(
            detect_pasted_image_path(&format!("file://{}", p.display()), &dir).as_deref(),
            Some("img/clip.png")
        );
        assert!(detect_pasted_image_path("just plain text", &dir).is_none());

        let _ = fs::remove_dir_all(&dir);
    }
}
