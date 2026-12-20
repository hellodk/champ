//! Opt-in automatic post-edit verification pass.
//!
//! Enabled via `CHAMP_VERIFY_AFTER_EDIT`:
//! - Unset / `0` / `false` / `off` / `no`: disabled (default).
//! - `1` / `true` / `on` / `yes`: auto-detects a project check command
//!   (`cargo check --tests`, `npm test`, or `pytest -q`).
//! - Any other non-empty string: executed directly as the verification command.

use std::path::Path;
use std::time::Instant;

const MAX_OUTPUT_CHARS: usize = 2000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifyResult {
    pub command: String,
    pub passed: bool,
    pub exit_code: Option<i32>,
    pub output_tail: String,
    pub duration_ms: u64,
}

pub fn resolve_verify_command(workspace: &Path) -> Option<String> {
    let raw = std::env::var("CHAMP_VERIFY_AFTER_EDIT").ok()?;
    resolve_verify_command_from_value(workspace, &raw)
}

pub fn resolve_verify_command_from_value(workspace: &Path, raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    match trimmed.to_ascii_lowercase().as_str() {
        "0" | "false" | "off" | "no" => None,
        "1" | "true" | "on" | "yes" => detect_default_verify_command(workspace),
        _ => Some(trimmed.to_string()),
    }
}

pub fn detect_default_verify_command(workspace: &Path) -> Option<String> {
    if workspace.join("Cargo.toml").exists() {
        return Some("cargo check --tests".to_string());
    }
    if workspace.join("package.json").exists() {
        return Some("npm test".to_string());
    }
    if workspace.join("pyproject.toml").exists()
        || workspace.join("pytest.ini").exists()
        || workspace.join("setup.cfg").exists()
    {
        return Some("pytest -q".to_string());
    }
    None
}

pub fn run_verify_command(workspace: &Path, command: &str) -> VerifyResult {
    let start = Instant::now();
    let mut cmd = match super::jobs::build_shell_command_std(workspace, command) {
        Ok(c) => c,
        Err(reason) => {
            return VerifyResult {
                command: command.to_string(),
                passed: false,
                exit_code: None,
                output_tail: reason,
                duration_ms: start.elapsed().as_millis() as u64,
            };
        }
    };
    match cmd.output() {
        Ok(out) => {
            let duration_ms = start.elapsed().as_millis() as u64;
            let mut combined = String::from_utf8_lossy(&out.stdout).to_string();
            let stderr = String::from_utf8_lossy(&out.stderr);
            if !stderr.is_empty() {
                if !combined.is_empty() && !combined.ends_with('\n') {
                    combined.push('\n');
                }
                combined.push_str(&stderr);
            }
            let output_tail = tail_chars(&combined, MAX_OUTPUT_CHARS);
            VerifyResult {
                command: command.to_string(),
                passed: out.status.success(),
                exit_code: out.status.code(),
                output_tail,
                duration_ms,
            }
        }
        Err(e) => VerifyResult {
            command: command.to_string(),
            passed: false,
            exit_code: None,
            output_tail: format!("failed to launch verify command: {e}"),
            duration_ms: start.elapsed().as_millis() as u64,
        },
    }
}

fn tail_chars(s: &str, max_chars: usize) -> String {
    let count = s.chars().count();
    if count <= max_chars {
        return s.to_string();
    }
    s.chars().skip(count - max_chars).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_ws(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "champ_verify_{}_{}_{}",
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
    fn disabled_by_default_and_explicit_false_values() {
        let ws = temp_ws("disabled");
        fs::write(ws.join("Cargo.toml"), "[package]\nname=\"x\"\n").unwrap();
        assert_eq!(resolve_verify_command_from_value(&ws, ""), None);
        assert_eq!(resolve_verify_command_from_value(&ws, "0"), None);
        assert_eq!(resolve_verify_command_from_value(&ws, "false"), None);
        assert_eq!(resolve_verify_command_from_value(&ws, "off"), None);
        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn auto_detects_project_command_and_accepts_custom_override() {
        let ws = temp_ws("detect");
        assert_eq!(resolve_verify_command_from_value(&ws, "1"), None);
        fs::write(ws.join("Cargo.toml"), "[package]\nname=\"x\"\n").unwrap();
        assert_eq!(
            resolve_verify_command_from_value(&ws, "true"),
            Some("cargo check --tests".to_string())
        );
        assert_eq!(
            resolve_verify_command_from_value(&ws, "cargo test --lib"),
            Some("cargo test --lib".to_string())
        );
        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn runs_verify_command_and_reports_pass_and_fail() {
        let ws = temp_ws("run");
        let ok = run_verify_command(&ws, "echo verify-ok");
        assert!(ok.passed);
        assert_eq!(ok.exit_code, Some(0));
        assert!(ok.output_tail.contains("verify-ok"));

        let fail = run_verify_command(&ws, "echo verify-boom && exit 3");
        assert!(!fail.passed);
        assert_eq!(fail.exit_code, Some(3));
        assert!(fail.output_tail.contains("verify-boom"));
        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn strips_sensitive_env_and_respects_required_isolation() {
        let ws = temp_ws("env_iso");
        std::env::set_var("OPENAI_API_KEY", "sk-secret-test-value");
        let res = run_verify_command(&ws, "printenv OPENAI_API_KEY || echo REDACTED");
        assert!(res.passed);
        assert!(res.output_tail.contains("REDACTED"));
        assert!(!res.output_tail.contains("sk-secret-test-value"));
        std::env::remove_var("OPENAI_API_KEY");

        std::env::set_var("CHAMP_REQUIRE_OS_ISOLATION", "1");
        std::env::set_var("CHAMP_BWRAP_BIN", "/nonexistent/bwrap-missing");
        let blocked = run_verify_command(&ws, "echo should-not-run");
        std::env::remove_var("CHAMP_REQUIRE_OS_ISOLATION");
        std::env::remove_var("CHAMP_BWRAP_BIN");
        assert!(!blocked.passed);
        assert!(blocked.output_tail.contains("failing closed"));
        let _ = fs::remove_dir_all(&ws);
    }
}
