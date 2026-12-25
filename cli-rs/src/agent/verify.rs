//! Opt-in automatic post-edit verification pass.
//!
//! Enabled via `CHAMP_VERIFY_AFTER_EDIT`:
//! - Unset / `0` / `false` / `off` / `no`: disabled (default).
//! - `1` / `true` / `on` / `yes`: auto-detects a project check command
//!   (`cargo check --tests`, `npm test`, or `pytest -q`).
//! - Any other non-empty string: executed directly as the verification command.

use std::io::Read;
use std::path::Path;
use std::process::Stdio;
use std::time::{Duration, Instant};

use tokio::io::AsyncReadExt;

const MAX_OUTPUT_CHARS: usize = 2000;
const DEFAULT_VERIFY_TIMEOUT_SECS: u64 = 120;
const MIN_VERIFY_TIMEOUT_SECS: u64 = 1;
const MAX_VERIFY_TIMEOUT_SECS: u64 = 1800;
const SYNC_POLL_INTERVAL_MS: u64 = 25;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifyResult {
    pub command: String,
    pub passed: bool,
    pub timed_out: bool,
    pub exit_code: Option<i32>,
    pub output_tail: String,
    pub duration_ms: u64,
}

pub fn resolve_verify_timeout() -> Duration {
    let secs = std::env::var("CHAMP_VERIFY_TIMEOUT_SECS")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .map(|s| s.clamp(MIN_VERIFY_TIMEOUT_SECS, MAX_VERIFY_TIMEOUT_SECS))
        .unwrap_or(DEFAULT_VERIFY_TIMEOUT_SECS);
    Duration::from_secs(secs)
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
    run_verify_command_with_timeout(workspace, command, resolve_verify_timeout())
}

pub fn run_verify_command_with_timeout(
    workspace: &Path,
    command: &str,
    timeout: Duration,
) -> VerifyResult {
    let start = Instant::now();
    let mut cmd = match super::jobs::build_shell_command_std(workspace, command) {
        Ok(c) => c,
        Err(reason) => {
            return VerifyResult {
                command: command.to_string(),
                passed: false,
                timed_out: false,
                exit_code: None,
                output_tail: reason,
                duration_ms: start.elapsed().as_millis() as u64,
            };
        }
    };
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        unsafe {
            cmd.pre_exec(|| {
                libc::setpgid(0, 0);
                Ok(())
            });
        }
    }
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            return VerifyResult {
                command: command.to_string(),
                passed: false,
                timed_out: false,
                exit_code: None,
                output_tail: format!("failed to launch verify command: {e}"),
                duration_ms: start.elapsed().as_millis() as u64,
            };
        }
    };
    let pid = Some(child.id());
    let stdout_handle = child.stdout.take().map(|mut s| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = s.read_to_end(&mut buf);
            buf
        })
    });
    let stderr_handle = child.stderr.take().map(|mut s| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = s.read_to_end(&mut buf);
            buf
        })
    });

    let mut timed_out = false;
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break Some(st),
            Ok(None) => {
                if start.elapsed() >= timeout {
                    timed_out = true;
                    super::jobs::terminate_process_group(pid);
                    let _ = child.kill();
                    let _ = child.wait();
                    break None;
                }
                std::thread::sleep(Duration::from_millis(SYNC_POLL_INTERVAL_MS));
            }
            Err(_) => {
                super::jobs::terminate_process_group(pid);
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
        }
    };

    let stdout_bytes = stdout_handle
        .and_then(|h| h.join().ok())
        .unwrap_or_default();
    let stderr_bytes = stderr_handle
        .and_then(|h| h.join().ok())
        .unwrap_or_default();
    build_verify_result(
        command,
        status,
        timed_out,
        false,
        timeout,
        &stdout_bytes,
        &stderr_bytes,
        start.elapsed().as_millis() as u64,
    )
}

pub async fn run_verify_command_async(
    workspace: &Path,
    command: &str,
    timeout: Duration,
    cancel: Option<&crate::cancel::CancelHandle>,
) -> VerifyResult {
    let start = Instant::now();
    if cancel.is_some_and(|c| c.is_cancelled()) {
        return VerifyResult {
            command: command.to_string(),
            passed: false,
            timed_out: false,
            exit_code: None,
            output_tail: "verification cancelled".to_string(),
            duration_ms: 0,
        };
    }
    let mut cmd = match super::jobs::build_shell_command(workspace, command) {
        Ok(c) => c,
        Err(reason) => {
            return VerifyResult {
                command: command.to_string(),
                passed: false,
                timed_out: false,
                exit_code: None,
                output_tail: reason,
                duration_ms: start.elapsed().as_millis() as u64,
            };
        }
    };
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            return VerifyResult {
                command: command.to_string(),
                passed: false,
                timed_out: false,
                exit_code: None,
                output_tail: format!("failed to launch verify command: {e}"),
                duration_ms: start.elapsed().as_millis() as u64,
            };
        }
    };
    let pid = child.id();
    let stdout_task = child.stdout.take().map(|mut s| {
        tokio::spawn(async move {
            let mut buf = Vec::new();
            let _ = s.read_to_end(&mut buf).await;
            buf
        })
    });
    let stderr_task = child.stderr.take().map(|mut s| {
        tokio::spawn(async move {
            let mut buf = Vec::new();
            let _ = s.read_to_end(&mut buf).await;
            buf
        })
    });

    let mut timed_out = false;
    let mut cancelled = false;
    let status = tokio::select! {
        res = child.wait() => res.ok(),
        _ = tokio::time::sleep(timeout) => {
            timed_out = true;
            super::jobs::terminate_process_group(pid);
            let _ = child.kill().await;
            let _ = child.wait().await;
            None
        }
        _ = async {
            match cancel {
                Some(c) => c.cancelled().await,
                None => std::future::pending::<()>().await,
            }
        } => {
            cancelled = true;
            super::jobs::terminate_process_group(pid);
            let _ = child.kill().await;
            let _ = child.wait().await;
            None
        }
    };

    let stdout_bytes = match stdout_task {
        Some(t) => tokio::time::timeout(Duration::from_millis(250), t)
            .await
            .ok()
            .and_then(|r| r.ok())
            .unwrap_or_default(),
        None => Vec::new(),
    };
    let stderr_bytes = match stderr_task {
        Some(t) => tokio::time::timeout(Duration::from_millis(250), t)
            .await
            .ok()
            .and_then(|r| r.ok())
            .unwrap_or_default(),
        None => Vec::new(),
    };

    build_verify_result(
        command,
        status,
        timed_out,
        cancelled,
        timeout,
        &stdout_bytes,
        &stderr_bytes,
        start.elapsed().as_millis() as u64,
    )
}

#[allow(clippy::too_many_arguments)]
fn build_verify_result(
    command: &str,
    status: Option<std::process::ExitStatus>,
    timed_out: bool,
    cancelled: bool,
    timeout: Duration,
    stdout_bytes: &[u8],
    stderr_bytes: &[u8],
    duration_ms: u64,
) -> VerifyResult {
    let mut combined = String::from_utf8_lossy(stdout_bytes).to_string();
    let stderr = String::from_utf8_lossy(stderr_bytes);
    if !stderr.is_empty() {
        if !combined.is_empty() && !combined.ends_with('\n') {
            combined.push('\n');
        }
        combined.push_str(&stderr);
    }
    if timed_out {
        if !combined.is_empty() && !combined.ends_with('\n') {
            combined.push('\n');
        }
        combined.push_str(&format!(
            "verify command timed out after {}s",
            timeout.as_secs().max(1)
        ));
    } else if cancelled {
        if !combined.is_empty() && !combined.ends_with('\n') {
            combined.push('\n');
        }
        combined.push_str("verification cancelled");
    }
    let output_tail = tail_chars(&combined, MAX_OUTPUT_CHARS);
    VerifyResult {
        command: command.to_string(),
        passed: !timed_out && !cancelled && status.is_some_and(|s| s.success()),
        timed_out,
        exit_code: status.and_then(|s| s.code()),
        output_tail,
        duration_ms,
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

    #[test]
    fn sync_verify_enforces_execution_timeout() {
        let ws = temp_ws("sync_timeout");
        #[cfg(windows)]
        let cmd = "ping -n 6 127.0.0.1 >nul";
        #[cfg(not(windows))]
        let cmd = "sleep 5";
        let res = run_verify_command_with_timeout(&ws, cmd, Duration::from_millis(250));
        assert!(!res.passed);
        assert!(res.timed_out);
        assert!(
            res.output_tail.contains("timed out"),
            "got: {}",
            res.output_tail
        );
        let _ = fs::remove_dir_all(&ws);
    }

    #[tokio::test]
    async fn async_verify_enforces_timeout_and_cancellation() {
        let ws = temp_ws("async_timeout");
        #[cfg(windows)]
        let cmd = "ping -n 6 127.0.0.1 >nul";
        #[cfg(not(windows))]
        let cmd = "sleep 5";

        let timed = run_verify_command_async(&ws, cmd, Duration::from_millis(250), None).await;
        assert!(!timed.passed);
        assert!(timed.timed_out);
        assert!(timed.output_tail.contains("timed out"));

        let cancel = crate::cancel::CancelHandle::new();
        let trigger = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(100)).await;
            trigger.cancel();
        });
        let started = Instant::now();
        let cancelled =
            run_verify_command_async(&ws, cmd, Duration::from_secs(10), Some(&cancel)).await;
        assert!(!cancelled.passed);
        assert!(!cancelled.timed_out);
        assert!(cancelled.output_tail.contains("cancelled"));
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "cancellation took too long: {:?}",
            started.elapsed()
        );
        let _ = fs::remove_dir_all(&ws);
    }
}
