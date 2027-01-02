//! Opt-in PTY shell execution with bounded head+tail capture (`BoundedOutputBuffer`),
//! incremental UTF-8-safe chunk streaming, cooperative `CancelHandle` cancellation,
//! and process-group teardown (#780, #800).

use std::path::Path;
use std::time::Duration;

use super::output_buffer::BoundedOutputBuffer;
use crate::cancel::CancelHandle;

/// Re-exported byte caps shared with non-PTY foreground capture (128 KiB head + 384 KiB tail = 512 KiB).
pub const PTY_HEAD_BYTES: usize = 128 * 1024;
pub const PTY_TAIL_BYTES: usize = 384 * 1024;

#[derive(Debug, Clone)]
pub struct StreamingCommandResult {
    pub exit_code: i32,
    pub output: String,
    pub timed_out: bool,
    pub cancelled: bool,
}

/// Decodes arbitrary byte slices into valid UTF-8 strings without splitting
/// multi-byte UTF-8 characters across chunk boundaries.
#[derive(Debug, Default)]
pub(crate) struct Utf8StreamDecoder {
    pending: Vec<u8>,
}

impl Utf8StreamDecoder {
    pub fn push(&mut self, bytes: &[u8]) -> String {
        if bytes.is_empty() {
            return String::new();
        }
        let mut combined = Vec::with_capacity(self.pending.len() + bytes.len());
        combined.extend_from_slice(&self.pending);
        combined.extend_from_slice(bytes);
        self.pending.clear();

        let mut out = String::new();
        let mut slice = combined.as_slice();
        while !slice.is_empty() {
            match std::str::from_utf8(slice) {
                Ok(valid) => {
                    out.push_str(valid);
                    break;
                }
                Err(err) => {
                    let valid_up_to = err.valid_up_to();
                    if valid_up_to > 0 {
                        // SAFETY: `valid_up_to` is guaranteed valid UTF-8.
                        out.push_str(std::str::from_utf8(&slice[..valid_up_to]).unwrap_or(""));
                    }
                    if let Some(error_len) = err.error_len() {
                        out.push('\u{FFFD}');
                        slice = &slice[valid_up_to + error_len..];
                    } else {
                        // Incomplete trailing UTF-8 sequence (1..=3 bytes) — carry to next chunk.
                        self.pending.extend_from_slice(&slice[valid_up_to..]);
                        break;
                    }
                }
            }
        }
        out
    }

    pub fn finish(&mut self) -> String {
        if self.pending.is_empty() {
            return String::new();
        }
        let trailing = std::mem::take(&mut self.pending);
        String::from_utf8_lossy(&trailing).into_owned()
    }
}

/// Opt-in PTY command execution for TTY-aware CLIs, streaming incremental output
/// with bounded head+tail capture and guaranteed process-group teardown on timeout/cancel.
pub async fn run_pty_command<F>(
    workspace: &Path,
    cwd: Option<&Path>,
    command: &str,
    timeout: Duration,
    cancel: Option<&CancelHandle>,
    mut on_chunk: F,
) -> Result<StreamingCommandResult, String>
where
    F: FnMut(&str) + Send,
{
    #[cfg(not(unix))]
    {
        use std::sync::{Arc, Mutex};
        let cb_slot = Arc::new(Mutex::new(&mut on_chunk));
        let _ = cb_slot;
        let opts = super::tools::ShellExecOptions {
            timeout,
            cancel,
            on_chunk: None,
            cwd,
        };
        let res = super::tools::run_shell_structured_with_options(workspace, command, opts).await?;
        let text = res.format_output();
        if !text.is_empty() {
            on_chunk(&text);
        }
        let exit_code = if res.timed_out {
            124
        } else if res.cancelled {
            130
        } else {
            res.exit_code.unwrap_or(-1)
        };
        return Ok(StreamingCommandResult {
            exit_code,
            output: text,
            timed_out: res.timed_out,
            cancelled: res.cancelled,
        });
    }
    #[cfg(unix)]
    {
        use std::os::fd::{FromRawFd, IntoRawFd};
        use std::process::Stdio;

        if cancel.is_some_and(CancelHandle::is_cancelled) {
            return Ok(StreamingCommandResult {
                exit_code: 130,
                output: String::new(),
                timed_out: false,
                cancelled: true,
            });
        }

        // Build command through standard OS isolation policy first so PTY honors Seatbelt/bwrap.
        let mut std_cmd = super::jobs::build_shell_command_std_in_dir(workspace, cwd, command)?;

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

        let mut capture = BoundedOutputBuffer::new(PTY_HEAD_BYTES, PTY_TAIL_BYTES);
        let mut decoder = Utf8StreamDecoder::default();
        let deadline = tokio::time::Instant::now() + timeout;
        let mut timed_out = false;
        let mut cancelled = false;

        let cancel_fut = async {
            if let Some(c) = cancel {
                c.cancelled().await;
            } else {
                std::future::pending::<()>().await;
            }
        };
        tokio::pin!(cancel_fut);

        loop {
            tokio::select! {
                maybe_chunk = rx.recv() => {
                    match maybe_chunk {
                        Some(bytes) => {
                            capture.push(&bytes);
                            let text = decoder.push(&bytes);
                            if !text.is_empty() {
                                on_chunk(&text);
                            }
                        }
                        None => break,
                    }
                }
                _ = tokio::time::sleep_until(deadline) => {
                    timed_out = true;
                    break;
                }
                _ = &mut cancel_fut => {
                    cancelled = true;
                    break;
                }
            }
        }

        let tail = decoder.finish();
        if !tail.is_empty() {
            on_chunk(&tail);
        }

        if timed_out || cancelled {
            super::jobs::terminate_process_group(pid);
            let _ = child.kill().await;
        }
        let status = tokio::time::timeout(Duration::from_millis(500), child.wait())
            .await
            .ok()
            .and_then(|r| r.ok());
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
            output: capture.render_lossy(),
            timed_out,
            cancelled,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utf8_stream_decoder_preserves_multibyte_chars_across_chunks() {
        let mut dec = Utf8StreamDecoder::default();
        // U+1F680 🚀 is 4 bytes: [0xF0, 0x9F, 0x9A, 0x80]
        let a = dec.push(&[b'h', b'i', 0xF0, 0x9F]);
        let b = dec.push(&[0x9A, 0x80, b'!']);
        assert_eq!(a, "hi");
        assert_eq!(b, "🚀!");
        assert_eq!(dec.finish(), "");
    }

    #[cfg(unix)]
    #[tokio::test]
    #[allow(clippy::await_holding_lock)]
    async fn pty_command_runs_with_tty_and_tears_down_cleanly_on_timeout_and_cancel() {
        let _guard = crate::security::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let prev = std::env::var_os("CHAMP_REQUIRE_OS_ISOLATION");
        std::env::set_var("CHAMP_REQUIRE_OS_ISOLATION", "0");

        let ws = std::env::temp_dir().join(format!("champ-pty-{}", std::process::id()));
        let sub = ws.join("sub");
        let _ = std::fs::create_dir_all(&sub);

        // 1. Verify TTY semantics (`test -t 1`) and `cwd` support.
        let tty_res = run_pty_command(
            &ws,
            Some(&sub),
            "if [ -t 1 ]; then printf 'IS_TTY:'; fi; pwd",
            Duration::from_secs(5),
            None,
            |_| {},
        )
        .await
        .expect("pty tty check");
        assert_eq!(tty_res.exit_code, 0);
        assert!(
            tty_res.output.contains("IS_TTY:"),
            "expected TTY inside PTY, got: {}",
            tty_res.output
        );
        assert!(
            tty_res.output.contains("sub"),
            "expected cwd inside sub, got: {}",
            tty_res.output
        );

        // 2. Verify clean timeout + process-group teardown.
        let started = std::time::Instant::now();
        let timeout_res = run_pty_command(
            &ws,
            None,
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

        // 3. Verify cooperative cancellation via CancelHandle.
        let cancel = CancelHandle::new();
        let cancel_clone = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(120)).await;
            cancel_clone.cancel();
        });
        let c_start = std::time::Instant::now();
        let cancel_res = run_pty_command(
            &ws,
            None,
            "sleep 30",
            Duration::from_secs(30),
            Some(&cancel),
            |_| {},
        )
        .await
        .expect("pty cancel check");
        assert!(cancel_res.cancelled);
        assert_eq!(cancel_res.exit_code, 130);
        assert!(
            c_start.elapsed() < Duration::from_millis(1500),
            "PTY cancel stalled: {:?}",
            c_start.elapsed()
        );

        if let Some(v) = prev {
            std::env::set_var("CHAMP_REQUIRE_OS_ISOLATION", v);
        } else {
            std::env::remove_var("CHAMP_REQUIRE_OS_ISOLATION");
        }
        let _ = std::fs::remove_dir_all(&ws);
    }
}
