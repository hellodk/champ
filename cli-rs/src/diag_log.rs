//! Rotating diagnostic log file for troubleshooting (`~/.champ/logs/champ.log`).
//!
//! Writes timestamped, secret-scrubbed entries controlled by `CHAMP_LOG_LEVEL`
//! (`error` | `warn` | `info` | `debug`, default `info`). Never panics or writes
//! to stderr so it is safe to call from the alternate-screen TUI.

use std::fs::{self, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::security::scrub_secrets_in_text;

pub const DEFAULT_MAX_BYTES: u64 = 5 * 1024 * 1024;
pub const DEFAULT_TAIL_LINES: usize = 80;

static LOG_WRITE_LOCK: Mutex<()> = Mutex::new(());

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum LogLevel {
    Error = 1,
    Warn = 2,
    Info = 3,
    Debug = 4,
}

impl LogLevel {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Error => "ERROR",
            Self::Warn => "WARN",
            Self::Info => "INFO",
            Self::Debug => "DEBUG",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "error" | "err" => Some(Self::Error),
            "warn" | "warning" => Some(Self::Warn),
            "info" => Some(Self::Info),
            "debug" | "trace" => Some(Self::Debug),
            _ => None,
        }
    }

    pub fn from_env() -> Self {
        std::env::var("CHAMP_LOG_LEVEL")
            .ok()
            .and_then(|v| Self::parse(&v))
            .unwrap_or(Self::Info)
    }
}

pub fn default_log_dir() -> PathBuf {
    if let Ok(custom) = std::env::var("CHAMP_LOG_DIR") {
        let trimmed = custom.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    if let Ok(home) = std::env::var("CHAMP_HOME") {
        let trimmed = home.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed).join("logs");
        }
    }
    let home = std::env::var("HOME")
        .or_else(|_| std::env::var("USERPROFILE"))
        .unwrap_or_else(|_| ".".to_string());
    PathBuf::from(home).join(".champ").join("logs")
}

pub fn default_log_path() -> PathBuf {
    default_log_dir().join("champ.log")
}

pub fn backup_log_path(path: &Path) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(".1");
    path.with_file_name(name)
}

pub fn log_error(component: &str, message: &str) {
    append_log(LogLevel::Error, component, message);
}

pub fn log_warn(component: &str, message: &str) {
    append_log(LogLevel::Warn, component, message);
}

pub fn log_info(component: &str, message: &str) {
    append_log(LogLevel::Info, component, message);
}

pub fn log_debug(component: &str, message: &str) {
    append_log(LogLevel::Debug, component, message);
}

pub fn append_log(level: LogLevel, component: &str, message: &str) {
    let max_level = LogLevel::from_env();
    if level > max_level {
        return;
    }
    let path = default_log_path();
    let _ = append_log_to_path(
        &path,
        level,
        max_level,
        component,
        message,
        DEFAULT_MAX_BYTES,
    );
}

pub fn append_log_to_path(
    path: &Path,
    level: LogLevel,
    max_level: LogLevel,
    component: &str,
    message: &str,
    max_bytes: u64,
) -> std::io::Result<()> {
    if level > max_level {
        return Ok(());
    }
    let _guard = LOG_WRITE_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    rotate_if_needed(path, max_bytes)?;
    let ts = unix_timestamp_iso();
    let clean_msg = scrub_secrets_in_text(&message.replace('\n', "\\n").replace('\r', "\\r"));
    let clean_comp = component.trim().replace(' ', "_");
    let line = format!("{ts} [{}] [{clean_comp}] {clean_msg}\n", level.as_str());
    let mut file = OpenOptions::new().create(true).append(true).open(path)?;
    file.write_all(line.as_bytes())?;
    Ok(())
}

fn rotate_if_needed(path: &Path, max_bytes: u64) -> std::io::Result<()> {
    if max_bytes == 0 || !path.exists() {
        return Ok(());
    }
    let len = fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    if len < max_bytes {
        return Ok(());
    }
    let backup = backup_log_path(path);
    if backup.exists() {
        let _ = fs::remove_file(&backup);
    }
    fs::rename(path, &backup)?;
    Ok(())
}

pub fn tail_lines(max_lines: usize) -> Vec<String> {
    tail_lines_from_path(&default_log_path(), max_lines)
}

pub fn tail_lines_from_path(path: &Path, max_lines: usize) -> Vec<String> {
    if max_lines == 0 || !path.exists() {
        return Vec::new();
    }
    let Ok(mut file) = fs::File::open(path) else {
        return Vec::new();
    };
    let len = file.metadata().map(|m| m.len()).unwrap_or(0);
    // Read up to the last 256 KiB so tailing stays fast on large log files.
    const MAX_TAIL_BYTES: u64 = 256 * 1024;
    if len > MAX_TAIL_BYTES {
        let _ = file.seek(SeekFrom::End(-(MAX_TAIL_BYTES as i64)));
    }
    let mut buf = String::new();
    if file.read_to_string(&mut buf).is_err() {
        return Vec::new();
    }
    let all: Vec<String> = buf.lines().map(|l| l.to_string()).collect();
    let start = all.len().saturating_sub(max_lines);
    all[start..].to_vec()
}

pub fn clear_logs() -> Result<(), String> {
    clear_logs_at_path(&default_log_path())
}

pub fn clear_logs_at_path(path: &Path) -> Result<(), String> {
    let _guard = LOG_WRITE_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let backup = backup_log_path(path);
    if path.exists() {
        fs::remove_file(path).map_err(|e| format!("failed to clear {}: {e}", path.display()))?;
    }
    if backup.exists() {
        fs::remove_file(&backup)
            .map_err(|e| format!("failed to clear {}: {e}", backup.display()))?;
    }
    Ok(())
}

pub fn run_logs_command(tail: usize, clear: bool) -> (i32, String, String) {
    let path = default_log_path();
    if clear {
        return match clear_logs_at_path(&path) {
            Ok(()) => (
                0,
                format!("Cleared diagnostic logs at {}\n", path.display()),
                String::new(),
            ),
            Err(e) => (1, String::new(), format!("{e}\n")),
        };
    }
    let lines = tail_lines_from_path(&path, tail);
    if lines.is_empty() {
        return (
            0,
            format!(
                "No diagnostic log entries yet ({}).\nSet CHAMP_LOG_LEVEL=debug for verbose output.\n",
                path.display()
            ),
            String::new(),
        );
    }
    let mut out = format!("# {} (last {} line(s))\n", path.display(), lines.len());
    for line in lines {
        out.push_str(&line);
        out.push('\n');
    }
    (0, out, String::new())
}

fn unix_timestamp_iso() -> String {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let secs = now.as_secs();
    let millis = now.subsec_millis();
    format!("{secs}.{millis:03}Z")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_log_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "champ_diag_log_{}_{}_{}",
            name,
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn level_parsing_and_filtering() {
        assert_eq!(LogLevel::parse("ERROR"), Some(LogLevel::Error));
        assert_eq!(LogLevel::parse("warn"), Some(LogLevel::Warn));
        assert_eq!(LogLevel::parse("info"), Some(LogLevel::Info));
        assert_eq!(LogLevel::parse("debug"), Some(LogLevel::Debug));
        assert_eq!(LogLevel::parse("bogus"), None);

        let dir = temp_log_dir("filter");
        let path = dir.join("champ.log");
        append_log_to_path(
            &path,
            LogLevel::Debug,
            LogLevel::Info,
            "test",
            "hidden",
            1024,
        )
        .unwrap();
        append_log_to_path(
            &path,
            LogLevel::Warn,
            LogLevel::Info,
            "test",
            "visible",
            1024,
        )
        .unwrap();
        let lines = tail_lines_from_path(&path, 10);
        assert_eq!(lines.len(), 1);
        assert!(lines[0].contains("[WARN]"));
        assert!(lines[0].contains("visible"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn scrubs_secrets_before_writing() {
        let dir = temp_log_dir("scrub");
        let path = dir.join("champ.log");
        let secret = "sk-proj-1234567890abcdefghijklmnop";
        append_log_to_path(
            &path,
            LogLevel::Error,
            LogLevel::Debug,
            "provider",
            &format!("auth failed with {secret}"),
            1024 * 1024,
        )
        .unwrap();
        let lines = tail_lines_from_path(&path, 10);
        assert_eq!(lines.len(), 1);
        assert!(!lines[0].contains(secret), "secret leaked: {}", lines[0]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rotates_file_when_exceeding_max_bytes() {
        let dir = temp_log_dir("rotate");
        let path = dir.join("champ.log");
        let payload = "x".repeat(80);
        append_log_to_path(&path, LogLevel::Info, LogLevel::Info, "rot", &payload, 64).unwrap();
        append_log_to_path(
            &path,
            LogLevel::Info,
            LogLevel::Info,
            "rot",
            "after-rot",
            64,
        )
        .unwrap();
        assert!(backup_log_path(&path).exists(), "backup .1 should exist");
        let lines = tail_lines_from_path(&path, 10);
        assert_eq!(lines.len(), 1);
        assert!(lines[0].contains("after-rot"));
        clear_logs_at_path(&path).unwrap();
        assert!(!path.exists());
        assert!(!backup_log_path(&path).exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn tail_returns_only_most_recent_lines() {
        let dir = temp_log_dir("tail");
        let path = dir.join("champ.log");
        for i in 1..=10 {
            append_log_to_path(
                &path,
                LogLevel::Info,
                LogLevel::Info,
                "tail",
                &format!("entry-{i}"),
                1024 * 1024,
            )
            .unwrap();
        }
        let lines = tail_lines_from_path(&path, 3);
        assert_eq!(lines.len(), 3);
        assert!(lines[0].contains("entry-8"));
        assert!(lines[2].contains("entry-10"));
        let _ = fs::remove_dir_all(&dir);
    }
}
