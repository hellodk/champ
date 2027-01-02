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
/// Maximum bytes retained per stream while continuously draining the rest.
const MAX_CAPTURE_BYTES: usize = 64 * 1024;
const CAPTURE_CHUNK_BYTES: usize = 8192;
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
    resolve_verify_command_for_edits(workspace, &[])
}

pub fn resolve_verify_command_for_edits(
    workspace: &Path,
    changed_paths: &[String],
) -> Option<String> {
    let raw = std::env::var("CHAMP_VERIFY_AFTER_EDIT").ok()?;
    resolve_verify_command_from_value_for_edits(workspace, &raw, changed_paths)
}

pub fn resolve_verify_command_from_value(workspace: &Path, raw: &str) -> Option<String> {
    resolve_verify_command_from_value_for_edits(workspace, raw, &[])
}

pub fn resolve_verify_command_from_value_for_edits(
    workspace: &Path,
    raw: &str,
    changed_paths: &[String],
) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    match trimmed.to_ascii_lowercase().as_str() {
        "0" | "false" | "off" | "no" => None,
        "1" | "true" | "on" | "yes" | "auto" => {
            if !changed_paths.is_empty() {
                detect_task_aware_verify_command(workspace, changed_paths)
                    .or_else(|| detect_default_verify_command(workspace))
            } else {
                detect_default_verify_command(workspace)
            }
        }
        _ => Some(trimmed.to_string()),
    }
}

/// Select the most relevant verification command for the edited file extensions.
pub fn detect_task_aware_verify_command(
    workspace: &Path,
    changed_paths: &[String],
) -> Option<String> {
    let has_ext = |exts: &[&str]| {
        changed_paths.iter().any(|p| {
            Path::new(p)
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| exts.contains(&e.to_ascii_lowercase().as_str()))
        })
    };
    if has_ext(&["rs"]) && workspace.join("Cargo.toml").exists() {
        return Some("cargo check --tests".to_string());
    }
    if has_ext(&["ts", "tsx", "js", "jsx", "mjs", "cjs"]) && workspace.join("package.json").exists()
    {
        return Some("npm test".to_string());
    }
    if has_ext(&["go"]) && workspace.join("go.mod").exists() {
        return Some("go test ./...".to_string());
    }
    if has_ext(&["py"])
        && (workspace.join("pyproject.toml").exists()
            || workspace.join("pytest.ini").exists()
            || workspace.join("setup.cfg").exists())
    {
        return Some("pytest -q".to_string());
    }
    if has_ext(&["tf", "hcl"]) {
        return Some("terraform validate".to_string());
    }
    None
}

pub fn detect_default_verify_command(workspace: &Path) -> Option<String> {
    if workspace.join("Cargo.toml").exists() {
        return Some("cargo check --tests".to_string());
    }
    if workspace.join("package.json").exists() {
        return Some("npm test".to_string());
    }
    if workspace.join("go.mod").exists() {
        return Some("go test ./...".to_string());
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
    let stdout_handle = child
        .stdout
        .take()
        .map(|s| std::thread::spawn(move || drain_bounded_sync(s)));
    let stderr_handle = child
        .stderr
        .take()
        .map(|s| std::thread::spawn(move || drain_bounded_sync(s)));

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

    let (stdout_bytes, stdout_truncated) = stdout_handle
        .and_then(|h| h.join().ok())
        .unwrap_or_default();
    let (stderr_bytes, stderr_truncated) = stderr_handle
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
        stdout_truncated || stderr_truncated,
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
    let stdout_task = child
        .stdout
        .take()
        .map(|s| tokio::spawn(async move { drain_bounded_async(s).await }));
    let stderr_task = child
        .stderr
        .take()
        .map(|s| tokio::spawn(async move { drain_bounded_async(s).await }));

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

    let (stdout_bytes, stdout_truncated) = match stdout_task {
        Some(t) => tokio::time::timeout(Duration::from_millis(250), t)
            .await
            .ok()
            .and_then(|r| r.ok())
            .unwrap_or_default(),
        None => (Vec::new(), false),
    };
    let (stderr_bytes, stderr_truncated) = match stderr_task {
        Some(t) => tokio::time::timeout(Duration::from_millis(250), t)
            .await
            .ok()
            .and_then(|r| r.ok())
            .unwrap_or_default(),
        None => (Vec::new(), false),
    };

    build_verify_result(
        command,
        status,
        timed_out,
        cancelled,
        timeout,
        &stdout_bytes,
        &stderr_bytes,
        stdout_truncated || stderr_truncated,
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
    output_truncated: bool,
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
    if output_truncated {
        if !combined.is_empty() && !combined.ends_with('\n') {
            combined.push('\n');
        }
        combined.push_str("[output truncated]");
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

/// Append `chunk` while retaining only the trailing `MAX_CAPTURE_BYTES`.
fn append_bounded(kept: &mut Vec<u8>, chunk: &[u8]) {
    if chunk.len() >= MAX_CAPTURE_BYTES {
        kept.clear();
        kept.extend_from_slice(&chunk[chunk.len() - MAX_CAPTURE_BYTES..]);
        return;
    }
    let overflow = kept.len().saturating_add(chunk.len()).saturating_sub(MAX_CAPTURE_BYTES);
    if overflow > 0 {
        kept.drain(..overflow.min(kept.len()));
    }
    kept.extend_from_slice(chunk);
}

/// Drain a child stream to EOF without buffering unbounded output.
fn drain_bounded_sync<R: Read>(mut reader: R) -> (Vec<u8>, bool) {
    let mut kept = Vec::new();
    let mut truncated = false;
    let mut chunk = [0u8; CAPTURE_CHUNK_BYTES];
    loop {
        match reader.read(&mut chunk) {
            Ok(0) => return (kept, truncated),
            Ok(n) => {
                if n == MAX_CAPTURE_BYTES || kept.len().saturating_add(n) > MAX_CAPTURE_BYTES {
                    truncated = true;
                }
                append_bounded(&mut kept, &chunk[..n]);
            }
            Err(_) => return (kept, truncated),
        }
    }
}

/// Drain an async child stream to EOF without buffering unbounded output.
async fn drain_bounded_async<R: tokio::io::AsyncRead + Unpin>(mut reader: R) -> (Vec<u8>, bool) {
    let mut kept = Vec::new();
    let mut truncated = false;
    let mut chunk = [0u8; CAPTURE_CHUNK_BYTES];
    loop {
        match reader.read(&mut chunk).await {
            Ok(0) => return (kept, truncated),
            Ok(n) => {
                if kept.len().saturating_add(n) > MAX_CAPTURE_BYTES {
                    truncated = true;
                }
                append_bounded(&mut kept, &chunk[..n]);
            }
            Err(_) => return (kept, truncated),
        }
    }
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

        let prev_iso = std::env::var_os("CHAMP_REQUIRE_OS_ISOLATION");
        let prev_bwrap = std::env::var_os("CHAMP_BWRAP_BIN");
        let prev_sb = std::env::var_os("CHAMP_SANDBOX_EXEC_BIN");
        std::env::set_var("CHAMP_REQUIRE_OS_ISOLATION", "1");
        std::env::set_var("CHAMP_BWRAP_BIN", "/nonexistent/bwrap-missing");
        std::env::set_var("CHAMP_SANDBOX_EXEC_BIN", "/nonexistent/sandbox-exec-missing");
        let blocked = run_verify_command(&ws, "echo should-not-run");
        match prev_iso {
            Some(v) => std::env::set_var("CHAMP_REQUIRE_OS_ISOLATION", v),
            None => std::env::remove_var("CHAMP_REQUIRE_OS_ISOLATION"),
        }
        match prev_bwrap {
            Some(v) => std::env::set_var("CHAMP_BWRAP_BIN", v),
            None => std::env::remove_var("CHAMP_BWRAP_BIN"),
        }
        match prev_sb {
            Some(v) => std::env::set_var("CHAMP_SANDBOX_EXEC_BIN", v),
            None => std::env::remove_var("CHAMP_SANDBOX_EXEC_BIN"),
        }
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

    #[test]
    fn sync_verify_bounds_retained_stdout_and_stderr_while_draining() {
        let ws = temp_ws("sync_bounded");
        let res = run_verify_command(
            &ws,
            "python3 -c 'import sys; sys.stdout.write(\"o\"*300000); sys.stderr.write(\"e\"*300000)'",
        );
        assert!(res.passed, "got: {}", res.output_tail);
        assert_eq!(res.exit_code, Some(0));
        assert!(res.output_tail.contains("[output truncated]"));
        assert!(res.output_tail.len() <= MAX_OUTPUT_CHARS + 128);
        let _ = fs::remove_dir_all(&ws);
    }

    #[tokio::test]
    async fn async_verify_bounds_retained_stdout_and_stderr_while_draining() {
        let ws = temp_ws("async_bounded");
        let res = run_verify_command_async(
            &ws,
            "python3 -c 'import sys; sys.stdout.write(\"o\"*300000); sys.stderr.write(\"e\"*300000)'",
            Duration::from_secs(10),
            None,
        )
        .await;
        assert!(res.passed, "got: {}", res.output_tail);
        assert_eq!(res.exit_code, Some(0));
        assert!(res.output_tail.contains("[output truncated]"));
        assert!(res.output_tail.len() <= MAX_OUTPUT_CHARS + 128);
        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn task_aware_verify_selects_command_for_edited_extension() {
        let ws = temp_ws("task_aware");
        fs::write(ws.join("Cargo.toml"), "[package]\nname = \"demo\"\n").unwrap();
        fs::write(ws.join("package.json"), "{}").unwrap();
        fs::write(ws.join("go.mod"), "module demo").unwrap();

        assert_eq!(
            resolve_verify_command_from_value_for_edits(&ws, "auto", &["src/lib.rs".into()]),
            Some("cargo check --tests".to_string())
        );
        assert_eq!(
            resolve_verify_command_from_value_for_edits(&ws, "auto", &["src/app.ts".into()]),
            Some("npm test".to_string())
        );
        assert_eq!(
            resolve_verify_command_from_value_for_edits(&ws, "auto", &["cmd/main.go".into()]),
            Some("go test ./...".to_string())
        );
        assert_eq!(
            resolve_verify_command_from_value_for_edits(&ws, "auto", &["infra/main.tf".into()]),
            Some("terraform validate".to_string())
        );
        assert_eq!(
            resolve_verify_command_from_value_for_edits(&ws, "off", &["src/lib.rs".into()]),
            None
        );
        let _ = fs::remove_dir_all(&ws);
    }
}
