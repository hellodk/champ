//! Streaming foreground shell execution (bounded head+tail capture) and opt-in
//! PTY execution with clean cancellation and process-group teardown (#800).

use std::path::Path;
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use tokio::io::AsyncReadExt;

/// Bounded head + tail accumulator so long-running commands never OOM while
/// preserving both early startup context and final error lines.
#[derive(Debug, Clone)]
pub struct HeadTailCapture {
    head_limit: usize,
    tail_limit: usize,
    head: Vec<u8>,
    tail: Vec<u8>,
    total_bytes: usize,
    omitted_bytes: usize,
}

impl HeadTailCapture {
    pub fn new(head_limit: usize, tail_limit: usize) -> Self {
        Self {
            head_limit: head_limit.max(256),
            tail_limit: tail_limit.max(256),
            head: Vec::new(),
            tail: Vec::new(),
            total_bytes: 0,
            omitted_bytes: 0,
        }
    }

    pub fn push(&mut self, chunk: &[u8]) {
        self.total_bytes = self.total_bytes.saturating_add(chunk.len());
        if self.head.len() < self.head_limit {
            let take = (self.head_limit - self.head.len()).min(chunk.len());
            self.head.extend_from_slice(&chunk[..take]);
            let rest = &chunk[take..];
            if !rest.is_empty() {
                self.push_tail(rest);
            }
        } else {
            self.push_tail(chunk);
        }
    }

    fn push_tail(&mut self, data: &[u8]) {
        if data.len() >= self.tail_limit {
            self.omitted_bytes = self
                .omitted_bytes
                .saturating_add(self.tail.len())
                .saturating_add(data.len() - self.tail_limit);
            self.tail.clear();
            self.tail
                .extend_from_slice(&data[data.len() - self.tail_limit..]);
            return;
        }
        self.tail.extend_from_slice(data);
        if self.tail.len() > self.tail_limit {
            let excess = self.tail.len() - self.tail_limit;
            self.tail.drain(..excess);
            self.omitted_bytes = self.omitted_bytes.saturating_add(excess);
        }
    }

    pub fn into_string(self) -> String {
        let head_str = String::from_utf8_lossy(&self.head);
        if self.tail.is_empty() {
            return head_str.into_owned();
        }
        let tail_str = String::from_utf8_lossy(&self.tail);
        if self.omitted_bytes == 0 {
            return format!("{head_str}{tail_str}");
        }
        format!(
            "{head_str}\n... [{} bytes omitted from middle; total {} bytes] ...\n{tail_str}",
            self.omitted_bytes, self.total_bytes
        )
    }
}

#[derive(Debug, Clone)]
pub struct StreamingCommandResult {
    pub exit_code: i32,
    pub output: String,
    pub timed_out: bool,
    pub cancelled: bool,
}

#[cfg(unix)]
fn terminate_process_group(pid: u32) {
    let pgid = -(pid as libc::pid_t);
    unsafe {
        libc::kill(pgid, libc::SIGTERM);
    }
    std::thread::sleep(Duration::from_millis(50));
    unsafe {
        libc::kill(pgid, libc::SIGKILL);
    }
}

/// Run a foreground shell command asynchronously, streaming live stdout/stderr
/// chunks to `on_chunk` while maintaining bounded head+tail capture and clean
/// process-group teardown on timeout or cancellation.
pub async fn run_streaming_command<F>(
    workspace: &Path,
    command: &str,
    timeout: Duration,
    abort: Option<Arc<AtomicBool>>,
    mut on_chunk: F,
) -> Result<StreamingCommandResult, String>
where
    F: FnMut(&str) + Send,
{
    let mut cmd = super::jobs::build_shell_command(workspace, command)?;
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("failed to spawn shell command: {e}"))?;
    let pid = child.id();
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();

    let (tx, mut rx) = tokio::sync::mpsc::channel::<Vec<u8>>(64);
    let spawn_reader = |pipe: Option<tokio::process::ChildStdout>,
                        tx: tokio::sync::mpsc::Sender<Vec<u8>>| {
        tokio::spawn(async move {
            let Some(mut p) = pipe else { return };
            let mut buf = [0u8; 4096];
            while let Ok(n) = p.read(&mut buf).await {
                if n == 0 {
                    break;
                }
                if tx.send(buf[..n].to_vec()).await.is_err() {
                    break;
                }
            }
        })
    };
    let spawn_err_reader = |pipe: Option<tokio::process::ChildStderr>,
                            tx: tokio::sync::mpsc::Sender<Vec<u8>>| {
        tokio::spawn(async move {
            let Some(mut p) = pipe else { return };
            let mut buf = [0u8; 4096];
            while let Ok(n) = p.read(&mut buf).await {
                if n == 0 {
                    break;
                }
                if tx.send(buf[..n].to_vec()).await.is_err() {
                    break;
                }
            }
        })
    };

    let t_out = spawn_reader(stdout, tx.clone());
    let t_err = spawn_err_reader(stderr, tx);

    let mut capture = HeadTailCapture::new(32 * 1024, 32 * 1024);
    let deadline = tokio::time::Instant::now() + timeout;
    let mut timed_out = false;
    let mut cancelled = false;
    let mut poll_tick = tokio::time::interval(Duration::from_millis(25));

    loop {
        tokio::select! {
            maybe_chunk = rx.recv() => {
                match maybe_chunk {
                    Some(bytes) => {
                        capture.push(&bytes);
                        let text = String::from_utf8_lossy(&bytes);
                        on_chunk(&text);
                    }
                    None => break,
                }
            }
            _ = tokio::time::sleep_until(deadline) => {
                timed_out = true;
                break;
            }
            _ = poll_tick.tick() => {
                if abort.as_ref().is_some_and(|a| a.load(Ordering::SeqCst)) {
                    cancelled = true;
                    break;
                }
            }
        }
    }

    if timed_out || cancelled {
        #[cfg(unix)]
        if let Some(p) = pid {
            terminate_process_group(p);
        }
        let _ = child.kill().await;
    }
    let status = child.wait().await.ok();
    t_out.abort();
    t_err.abort();

    let exit_code = if timed_out {
        124
    } else if cancelled {
        130
    } else {
        status.and_then(|s| s.code()).unwrap_or(-1)
    };
    Ok(StreamingCommandResult {
        exit_code,
        output: capture.into_string(),
        timed_out,
        cancelled,
    })
}

/// Opt-in PTY command execution for TTY-aware CLIs, streaming incremental output
/// with bounded head+tail capture and guaranteed process-group teardown on timeout/cancel.
pub async fn run_pty_command<F>(
    workspace: &Path,
    command: &str,
    timeout: Duration,
    abort: Option<Arc<AtomicBool>>,
    mut on_chunk: F,
) -> Result<StreamingCommandResult, String>
where
    F: FnMut(&str) + Send,
{
    #[cfg(not(unix))]
    {
        return run_streaming_command(workspace, command, timeout, abort, on_chunk).await;
    }
    #[cfg(unix)]
    {
        use std::os::fd::{FromRawFd, IntoRawFd};

        // Build command through standard OS isolation policy first so PTY honors Seatbelt/bwrap.
        let mut std_cmd = super::jobs::build_shell_command_std(workspace, command)?;

        let mut master_fd: libc::c_int = -1;
        let mut slave_fd: libc::c_int = -1;
        let rc = unsafe {
            libc::openpty(
                &mut master_fd,
                &mut slave_fd,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        if rc != 0 {
            return Err(format!(
                "openpty failed: {}",
                std::io::Error::last_os_error()
            ));
        }

        // SAFETY: `openpty` returned two valid owned FDs.
        let slave_in = unsafe { std::fs::File::from_raw_fd(slave_fd) };
        let slave_out = slave_in
            .try_clone()
            .map_err(|e| format!("clone pty slave stdout: {e}"))?;
        let slave_err = slave_in
            .try_clone()
            .map_err(|e| format!("clone pty slave stderr: {e}"))?;
        let master_file = unsafe { std::fs::File::from_raw_fd(master_fd) };

        std_cmd
            .stdin(Stdio::from(slave_in))
            .stdout(Stdio::from(slave_out))
            .stderr(Stdio::from(slave_err));

        let mut cmd = tokio::process::Command::from(std_cmd);
        cmd.kill_on_drop(true);
        unsafe {
            cmd.pre_exec(|| {
                libc::setsid();
                // Make stdin (the PTY slave) the controlling terminal if permitted.
                #[allow(clippy::useless_conversion)]
                let _ = libc::ioctl(0, libc::TIOCSCTTY.into(), 0);
                Ok(())
            });
        }

        let mut child = cmd
            .spawn()
            .map_err(|e| format!("failed to spawn PTY command: {e}"))?;
        // Close parent-held slave FDs immediately so master observes EOF/EIO when child exits.
        drop(cmd);
        let pid = child.id();

        // Read from master PTY FD on a dedicated blocking task so EOF/EIO doesn't block Tokio.
        let (tx, mut rx) = tokio::sync::mpsc::channel::<Vec<u8>>(64);
        let raw_master = master_file.into_raw_fd();
        let reader_handle = tokio::task::spawn_blocking(move || {
            use std::io::Read;
            let mut file = unsafe { std::fs::File::from_raw_fd(raw_master) };
            let mut buf = [0u8; 4096];
            loop {
                match file.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        if tx.blocking_send(buf[..n].to_vec()).is_err() {
                            break;
                        }
                    }
                    // On Linux, reading master after slave closes yields EIO.
                    Err(_) => break,
                }
            }
        });

        let mut capture = HeadTailCapture::new(32 * 1024, 32 * 1024);
        let deadline = tokio::time::Instant::now() + timeout;
        let mut timed_out = false;
        let mut cancelled = false;
        let mut poll_tick = tokio::time::interval(Duration::from_millis(25));

        loop {
            tokio::select! {
                maybe_chunk = rx.recv() => {
                    match maybe_chunk {
                        Some(bytes) => {
                            capture.push(&bytes);
                            let text = String::from_utf8_lossy(&bytes);
                            on_chunk(&text);
                        }
                        None => break,
                    }
                }
                _ = tokio::time::sleep_until(deadline) => {
                    timed_out = true;
                    break;
                }
                _ = poll_tick.tick() => {
                    if abort.as_ref().is_some_and(|a| a.load(Ordering::SeqCst)) {
                        cancelled = true;
                        break;
                    }
                }
            }
        }

        if timed_out || cancelled {
            if let Some(p) = pid {
                terminate_process_group(p);
            }
            let _ = child.kill().await;
        }
        let status = child.wait().await.ok();
        let _ = tokio::time::timeout(Duration::from_millis(250), reader_handle).await;

        let exit_code = if timed_out {
            124
        } else if cancelled {
            130
        } else {
            status.and_then(|s| s.code()).unwrap_or(-1)
        };
        Ok(StreamingCommandResult {
            exit_code,
            output: capture.into_string(),
            timed_out,
            cancelled,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn head_tail_capture_preserves_head_and_tail_with_omission_marker() {
        let mut cap = HeadTailCapture::new(256, 256);
        cap.push(&b"HEAD_MARKER_".repeat(30));
        cap.push(&b"MIDDLE_NOISE_".repeat(80));
        cap.push(&b"TAIL_MARKER_".repeat(30));
        let out = cap.into_string();
        assert!(out.starts_with("HEAD_MARKER_"));
        assert!(out.contains("bytes omitted from middle"));
        assert!(out.ends_with("TAIL_MARKER_"));
    }

    #[tokio::test]
    #[allow(clippy::await_holding_lock)]
    async fn streaming_command_emits_incremental_chunks_before_completion() {
        let _guard = crate::security::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let prev = std::env::var_os("CHAMP_REQUIRE_OS_ISOLATION");
        std::env::set_var("CHAMP_REQUIRE_OS_ISOLATION", "0");

        let ws = std::env::temp_dir().join(format!("champ-stream-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&ws);
        let mut chunks = Vec::new();
        let res = run_streaming_command(
            &ws,
            "printf 'chunk1\\n'; sleep 0.08; printf 'chunk2\\n'",
            Duration::from_secs(5),
            None,
            |c| chunks.push(c.to_string()),
        )
        .await
        .expect("streaming command");

        if let Some(v) = prev {
            std::env::set_var("CHAMP_REQUIRE_OS_ISOLATION", v);
        } else {
            std::env::remove_var("CHAMP_REQUIRE_OS_ISOLATION");
        }

        assert_eq!(res.exit_code, 0);
        assert!(res.output.contains("chunk1"));
        assert!(res.output.contains("chunk2"));
        assert!(chunks.len() >= 2, "expected incremental chunks, got {chunks:?}");
        let _ = std::fs::remove_dir_all(&ws);
    }

    #[cfg(unix)]
    #[tokio::test]
    #[allow(clippy::await_holding_lock)]
    async fn pty_command_runs_with_tty_and_tears_down_cleanly_on_timeout() {
        let _guard = crate::security::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let prev = std::env::var_os("CHAMP_REQUIRE_OS_ISOLATION");
        std::env::set_var("CHAMP_REQUIRE_OS_ISOLATION", "0");

        let ws = std::env::temp_dir().join(format!("champ-pty-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&ws);

        // 1. Verify TTY semantics (`test -t 1`).
        let tty_res = run_pty_command(
            &ws,
            "if [ -t 1 ]; then echo IS_TTY; else echo NO_TTY; fi",
            Duration::from_secs(5),
            None,
            |_| {},
        )
        .await
        .expect("pty tty check");
        assert_eq!(tty_res.exit_code, 0);
        assert!(
            tty_res.output.contains("IS_TTY"),
            "expected TTY inside PTY, got: {}",
            tty_res.output
        );

        // 2. Verify clean timeout + process-group teardown.
        let started = std::time::Instant::now();
        let timeout_res = run_pty_command(
            &ws,
            "echo started; sleep 30",
            Duration::from_millis(200),
            None,
            |_| {},
        )
        .await
        .expect("pty timeout check");
        assert!(timeout_res.timed_out);
        assert_eq!(timeout_res.exit_code, 124);
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "PTY teardown stalled: {:?}",
            started.elapsed()
        );

        if let Some(v) = prev {
            std::env::set_var("CHAMP_REQUIRE_OS_ISOLATION", v);
        } else {
            std::env::remove_var("CHAMP_REQUIRE_OS_ISOLATION");
        }
        let _ = std::fs::remove_dir_all(&ws);
    }
}
