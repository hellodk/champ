//! Background shell job lifecycle manager (list, read logs, kill).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Serialize;
use tokio::io::AsyncReadExt;

use super::wall_clock::{job_wall_clock_timeout, max_active_jobs};

const MAX_LOG_BYTES: usize = 512 * 1024;
const MAX_COMPLETED_JOBS: usize = 100;

#[derive(Debug, Clone, Serialize)]
pub struct JobSnapshot {
    pub id: String,
    pub workspace: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub owner_id: Option<String>,
    pub command: String,
    pub status: String,
    pub pid: Option<u32>,
    pub exit_code: Option<i32>,
    pub started_at: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub deadline_at: Option<u64>,
    pub truncated: bool,
    pub output_bytes: usize,
}

struct JobEntry {
    id: String,
    seq: u64,
    workspace: PathBuf,
    owner_id: Option<String>,
    command: String,
    status: String,
    pid: Option<u32>,
    exit_code: Option<i32>,
    started_at: u64,
    deadline_at: Option<u64>,
    log: Vec<u8>,
    truncated: bool,
    kill_requested: bool,
    kill_tx: Option<tokio::sync::oneshot::Sender<()>>,
}

impl JobEntry {
    fn snapshot(&self) -> JobSnapshot {
        JobSnapshot {
            id: self.id.clone(),
            workspace: self.workspace.display().to_string(),
            owner_id: self.owner_id.clone(),
            command: self.command.clone(),
            status: self.status.clone(),
            pid: self.pid,
            exit_code: self.exit_code,
            started_at: self.started_at,
            deadline_at: self.deadline_at,
            truncated: self.truncated,
            output_bytes: self.log.len(),
        }
    }

    fn append_bytes(&mut self, bytes: &[u8]) {
        self.log.extend_from_slice(bytes);
        if self.log.len() > MAX_LOG_BYTES {
            let excess = self.log.len() - MAX_LOG_BYTES;
            self.log.drain(..excess);
            self.truncated = true;
        }
    }
}

pub struct JobManager {
    jobs: Mutex<HashMap<String, JobEntry>>,
    active_spawning: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    seq: Mutex<u64>,
}

struct SpawnSlotGuard {
    active_spawning: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    armed: bool,
}

impl Drop for SpawnSlotGuard {
    fn drop(&mut self) {
        if self.armed {
            self.active_spawning
                .fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
        }
    }
}

impl JobManager {
    pub fn new() -> Self {
        Self {
            jobs: Mutex::new(HashMap::new()),
            active_spawning: std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            seq: Mutex::new(0),
        }
    }

    fn lock_jobs(&self) -> std::sync::MutexGuard<'_, HashMap<String, JobEntry>> {
        self.jobs.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn lock_seq(&self) -> std::sync::MutexGuard<'_, u64> {
        self.seq.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn global() -> &'static Arc<JobManager> {
        static GLOBAL: OnceLock<Arc<JobManager>> = OnceLock::new();
        GLOBAL.get_or_init(|| Arc::new(JobManager::new()))
    }

    pub async fn start(
        self: &Arc<Self>,
        workspace: &Path,
        command: &str,
    ) -> Result<JobSnapshot, String> {
        self.start_owned(workspace, None, command).await
    }

    pub async fn start_owned(
        self: &Arc<Self>,
        workspace: &Path,
        owner_id: Option<&str>,
        command: &str,
    ) -> Result<JobSnapshot, String> {
        self.start_owned_in_dir(workspace, None, owner_id, command)
            .await
    }

    pub async fn start_owned_in_dir(
        self: &Arc<Self>,
        workspace: &Path,
        cwd: Option<&Path>,
        owner_id: Option<&str>,
        command: &str,
    ) -> Result<JobSnapshot, String> {
        let mut spawn_guard = {
            let map = self.lock_jobs();
            let active = count_active_locked(&map)
                + self
                    .active_spawning
                    .load(std::sync::atomic::Ordering::SeqCst);
            let cap = max_active_jobs();
            if active >= cap {
                return Err(format!(
                    "too many active background jobs ({active}/{cap}); wait for jobs to finish or kill one"
                ));
            }
            self.active_spawning
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            SpawnSlotGuard {
                active_spawning: Arc::clone(&self.active_spawning),
                armed: true,
            }
        };
        let canon_ws = canonical_workspace(workspace);
        let mut cmd = build_shell_command_in_dir(&canon_ws, cwd, command)?;
        cmd.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = cmd
            .spawn()
            .map_err(|e| format!("failed to spawn job: {e}"))?;
        let pid = child.id();

        let seq_num = {
            let mut s = self.lock_seq();
            *s += 1;
            *s
        };
        let id = format!("job-{}-{}", now_secs(), seq_num);
        let (kill_tx, mut kill_rx) = tokio::sync::oneshot::channel::<()>();
        let started_at = now_secs();
        let deadline_at = job_wall_clock_timeout().map(|d| started_at.saturating_add(d.as_secs()));

        let entry = JobEntry {
            id: id.clone(),
            seq: seq_num,
            workspace: canon_ws,
            owner_id: owner_id.map(str::to_string),
            command: command.to_string(),
            status: "running".into(),
            pid,
            exit_code: None,
            started_at,
            deadline_at,
            log: Vec::new(),
            truncated: false,
            kill_requested: false,
            kill_tx: Some(kill_tx),
        };
        let snap = entry.snapshot();
        {
            let mut map = self.lock_jobs();
            map.insert(id.clone(), entry);
            // Slot is now tracked inside `map` as an active job.
            self.active_spawning
                .fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
            spawn_guard.armed = false;
            prune_completed_locked(&mut map);
        }

        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        let mgr_out = Arc::clone(self);
        let id_out = id.clone();
        let out_task = stdout.map(|mut out| {
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
                while let Ok(n) = out.read(&mut buf).await {
                    if n == 0 {
                        break;
                    }
                    let mut map = mgr_out.lock_jobs();
                    if let Some(j) = map.get_mut(&id_out) {
                        j.append_bytes(&buf[..n]);
                    }
                }
            })
        });
        let mgr_err = Arc::clone(self);
        let id_err = id.clone();
        let err_task = stderr.map(|mut err| {
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
                while let Ok(n) = err.read(&mut buf).await {
                    if n == 0 {
                        break;
                    }
                    let mut map = mgr_err.lock_jobs();
                    if let Some(j) = map.get_mut(&id_err) {
                        j.append_bytes(&buf[..n]);
                    }
                }
            })
        });

        let mgr_wait = Arc::clone(self);
        let id_wait = id.clone();
        let wall_timeout = job_wall_clock_timeout();
        tokio::spawn(async move {
            let drain_io =
                async |out: Option<tokio::task::JoinHandle<()>>,
                       err: Option<tokio::task::JoinHandle<()>>| {
                    if let Some(h) = out {
                        let _ = tokio::time::timeout(std::time::Duration::from_secs(2), h).await;
                    }
                    if let Some(h) = err {
                        let _ = tokio::time::timeout(std::time::Duration::from_secs(2), h).await;
                    }
                };
            let finalize = |code: Option<i32>, status: &'static str| {
                mark_job_done(&mgr_wait, &id_wait, code, status);
            };
            let exit_status = |code: Option<i32>| -> &'static str {
                let kill_requested = mgr_wait
                    .lock_jobs()
                    .get(&id_wait)
                    .is_some_and(|j| j.kill_requested);
                if kill_requested {
                    "killed"
                } else if code == Some(0) {
                    "completed"
                } else {
                    "failed"
                }
            };
            match wall_timeout {
                Some(dur) => tokio::select! {
                    biased;
                    _ = &mut kill_rx => {
                        terminate_process_group(pid);
                        let _ = child.kill().await;
                        finalize(child.wait().await.ok().and_then(|s| s.code()), "killed");
                    }
                    _ = tokio::time::sleep(dur) => {
                        terminate_process_group(pid);
                        let _ = child.kill().await;
                        let code = child.wait().await.ok().and_then(|s| s.code());
                        {
                            let mut map = mgr_wait.lock_jobs();
                            if let Some(j) = map.get_mut(&id_wait) {
                                j.kill_requested = true;
                            }
                        }
                        drain_io(out_task, err_task).await;
                        finalize(code, "timed_out");
                    }
                    res = child.wait() => {
                        let code = res.ok().and_then(|s| s.code());
                        drain_io(out_task, err_task).await;
                        finalize(code, exit_status(code));
                    }
                },
                None => tokio::select! {
                    biased;
                    _ = &mut kill_rx => {
                        terminate_process_group(pid);
                        let _ = child.kill().await;
                        finalize(child.wait().await.ok().and_then(|s| s.code()), "killed");
                    }
                    res = child.wait() => {
                        let code = res.ok().and_then(|s| s.code());
                        drain_io(out_task, err_task).await;
                        finalize(code, exit_status(code));
                    }
                },
            }
        });

        Ok(snap)
    }

    pub fn list(&self, workspace: Option<&Path>) -> Vec<JobSnapshot> {
        let canon = workspace.map(canonical_workspace);
        let map = self.lock_jobs();
        let mut out: Vec<JobSnapshot> = map
            .values()
            .filter(|j| canon.as_ref().is_none_or(|ws| j.workspace == *ws))
            .map(|j| j.snapshot())
            .collect();
        out.sort_by(|a, b| a.started_at.cmp(&b.started_at).then(a.id.cmp(&b.id)));
        out
    }

    pub fn read(
        &self,
        id: &str,
        tail_lines: Option<usize>,
        offset_bytes: Option<usize>,
    ) -> Result<(JobSnapshot, String), String> {
        self.read_scoped(None, id, tail_lines, offset_bytes)
    }

    pub fn read_in_workspace(
        &self,
        workspace: &Path,
        id: &str,
        tail_lines: Option<usize>,
        offset_bytes: Option<usize>,
    ) -> Result<(JobSnapshot, String), String> {
        let canon = canonical_workspace(workspace);
        self.read_scoped(Some(&canon), id, tail_lines, offset_bytes)
    }

    fn read_scoped(
        &self,
        workspace: Option<&Path>,
        id: &str,
        tail_lines: Option<usize>,
        offset_bytes: Option<usize>,
    ) -> Result<(JobSnapshot, String), String> {
        let map = self.lock_jobs();
        let entry = map
            .get(id)
            .filter(|e| workspace.is_none_or(|ws| e.workspace == ws))
            .ok_or_else(|| format!("unknown background job: {id}"))?;
        let slice = match offset_bytes {
            Some(off) if off < entry.log.len() => &entry.log[off..],
            Some(_) => &[],
            None => &entry.log[..],
        };
        let mut text = String::from_utf8_lossy(slice).into_owned();
        if let Some(n) = tail_lines {
            let lines: Vec<&str> = text.lines().collect();
            let start = lines.len().saturating_sub(n);
            text = lines[start..].join("\n");
            if !text.is_empty() {
                text.push('\n');
            }
        }
        Ok((entry.snapshot(), text))
    }

    pub fn kill(&self, id: &str) -> Result<JobSnapshot, String> {
        self.kill_scoped(None, id)
    }

    pub fn kill_in_workspace(&self, workspace: &Path, id: &str) -> Result<JobSnapshot, String> {
        let canon = canonical_workspace(workspace);
        self.kill_scoped(Some(&canon), id)
    }

    fn kill_scoped(&self, workspace: Option<&Path>, id: &str) -> Result<JobSnapshot, String> {
        let mut map = self.lock_jobs();
        let entry = map
            .get_mut(id)
            .filter(|e| workspace.is_none_or(|ws| e.workspace == ws))
            .ok_or_else(|| format!("unknown background job: {id}"))?;
        request_kill_entry(entry);
        let snap = entry.snapshot();
        prune_completed_locked(&mut map);
        Ok(snap)
    }

    pub fn kill_owner(&self, owner_id: &str) -> usize {
        let mut map = self.lock_jobs();
        let mut count = 0usize;
        for entry in map.values_mut() {
            if entry.owner_id.as_deref() == Some(owner_id) && request_kill_entry(entry) {
                count += 1;
            }
        }
        prune_completed_locked(&mut map);
        count
    }

    pub fn kill_workspace(&self, workspace: &Path) -> usize {
        let canon = canonical_workspace(workspace);
        let mut map = self.lock_jobs();
        let mut count = 0usize;
        for entry in map.values_mut() {
            if entry.workspace == canon && request_kill_entry(entry) {
                count += 1;
            }
        }
        prune_completed_locked(&mut map);
        count
    }

    pub fn kill_all(&self) -> usize {
        let mut map = self.lock_jobs();
        let mut count = 0usize;
        for entry in map.values_mut() {
            if request_kill_entry(entry) {
                count += 1;
            }
        }
        prune_completed_locked(&mut map);
        count
    }
}

impl Default for JobManager {
    fn default() -> Self {
        Self::new()
    }
}

fn request_kill_entry(entry: &mut JobEntry) -> bool {
    if let Some(tx) = entry.kill_tx.take() {
        entry.kill_requested = true;
        entry.status = "killing".into();
        let _ = tx.send(());
        terminate_process_group(entry.pid);
        true
    } else {
        false
    }
}

fn canonical_workspace(workspace: &Path) -> PathBuf {
    workspace
        .canonicalize()
        .unwrap_or_else(|_| workspace.to_path_buf())
}

pub fn is_job_active(status: &str) -> bool {
    !matches!(
        status,
        "completed" | "failed" | "killed" | "timed_out" | "exited"
    )
}

pub fn format_job_line(j: &JobSnapshot) -> String {
    let elapsed = now_secs().saturating_sub(j.started_at);
    let deadline_note = if j.deadline_at.is_some() {
        format!(
            "timeout at {}s",
            j.deadline_at
                .unwrap_or(j.started_at)
                .saturating_sub(j.started_at)
        )
    } else {
        "no timeout configured".into()
    };
    format!(
        "{} [{}] elapsed={}s · {} · {}",
        j.id, j.status, elapsed, deadline_note, j.command
    )
}

pub fn background_job_attention_message(workspace: &Path) -> Option<String> {
    let jobs: Vec<JobSnapshot> = JobManager::global()
        .list(Some(workspace))
        .into_iter()
        .filter(|j| is_job_active(&j.status))
        .collect();
    let cap = max_active_jobs();
    if jobs.len() >= cap {
        return Some(format!(
            "at cap ({}/{}); new background commands may be rejected",
            jobs.len(),
            cap
        ));
    }
    let stuck_after = super::wall_clock::job_stuck_warn_after().as_secs();
    let now = now_secs();
    if jobs
        .iter()
        .any(|j| now.saturating_sub(j.started_at) >= stuck_after)
    {
        return Some(format!(
            "running longer than {stuck_after}s — inspect /tasks or kill_terminal_job"
        ));
    }
    None
}

fn count_active_locked(map: &HashMap<String, JobEntry>) -> usize {
    map.values().filter(|e| is_job_active(&e.status)).count()
}

fn mark_job_done(mgr: &JobManager, id: &str, code: Option<i32>, status: &str) {
    let mut map = mgr.lock_jobs();
    if let Some(j) = map.get_mut(id) {
        j.exit_code = code;
        j.status = status.into();
        j.kill_tx = None;
    }
    prune_completed_locked(&mut map);
}

fn prune_completed_locked(map: &mut HashMap<String, JobEntry>) {
    let completed: Vec<(u64, u64, String)> = map
        .iter()
        .filter(|(_, e)| {
            e.kill_tx.is_none()
                && matches!(
                    e.status.as_str(),
                    "completed" | "failed" | "killed" | "timed_out"
                )
        })
        .map(|(k, e)| (e.started_at, e.seq, k.clone()))
        .collect();
    if completed.len() <= MAX_COMPLETED_JOBS {
        return;
    }
    let mut sorted = completed;
    sorted.sort();
    let excess = sorted.len() - MAX_COMPLETED_JOBS;
    for (_, _, id) in sorted.into_iter().take(excess) {
        map.remove(&id);
    }
}

pub(crate) fn terminate_process_group(pid: Option<u32>) {
    #[cfg(unix)]
    if let Some(p) = pid {
        if let Ok(pgid) = i32::try_from(p) {
            if pgid > 0 {
                unsafe {
                    libc::kill(-pgid, libc::SIGKILL);
                }
            }
        }
    }
    #[cfg(windows)]
    if let Some(p) = pid {
        let _ = std::process::Command::new("taskkill")
            .args(["/PID", &p.to_string(), "/T", "/F"])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
    }
    #[cfg(all(not(unix), not(windows)))]
    let _ = pid;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OsIsolationMode {
    Auto,
    Required,
    Disabled,
}

static OS_ISOLATION_OVERRIDE: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

pub fn resolve_os_isolation_mode_from_value(raw: Option<&str>) -> OsIsolationMode {
    match raw.map(|s| s.trim().to_ascii_lowercase()).as_deref() {
        Some("1") | Some("true") | Some("on") | Some("yes") => OsIsolationMode::Required,
        Some("0") | Some("false") | Some("off") | Some("no") => OsIsolationMode::Disabled,
        _ => OsIsolationMode::Auto,
    }
}

/// Sets a runtime override for OS sandbox isolation (e.g. from `/sandbox`), or clears it with `None`.
pub fn set_os_isolation_override(mode: Option<OsIsolationMode>) {
    let encoded = match mode {
        None => 0,
        Some(OsIsolationMode::Auto) => 1,
        Some(OsIsolationMode::Required) => 2,
        Some(OsIsolationMode::Disabled) => 3,
    };
    OS_ISOLATION_OVERRIDE.store(encoded, std::sync::atomic::Ordering::SeqCst);
}

pub fn os_isolation_override() -> Option<OsIsolationMode> {
    match OS_ISOLATION_OVERRIDE.load(std::sync::atomic::Ordering::SeqCst) {
        1 => Some(OsIsolationMode::Auto),
        2 => Some(OsIsolationMode::Required),
        3 => Some(OsIsolationMode::Disabled),
        _ => None,
    }
}

pub fn os_isolation_mode() -> OsIsolationMode {
    if let Some(mode) = os_isolation_override() {
        return mode;
    }
    let raw = std::env::var("CHAMP_REQUIRE_OS_ISOLATION").ok();
    resolve_os_isolation_mode_from_value(raw.as_deref())
}

pub fn os_isolation_required() -> bool {
    os_isolation_mode() == OsIsolationMode::Required
}

/// Returns whether OS isolation is currently active and a short human-readable status label.
pub fn sandbox_status() -> (bool, String) {
    match os_isolation_mode() {
        OsIsolationMode::Disabled => {
            if os_isolation_override().is_some() {
                (false, "disabled (host shell)".into())
            } else {
                (false, "disabled (CHAMP_REQUIRE_OS_ISOLATION=0)".into())
            }
        }
        OsIsolationMode::Required => {
            #[cfg(target_os = "macos")]
            {
                match super::seatbelt::probe_seatbelt_isolation() {
                    Ok(ver) => (true, format!("active ({ver}, policy: required)")),
                    Err(reason) => (false, format!("unavailable (required): {reason}")),
                }
            }
            #[cfg(not(target_os = "macos"))]
            {
                match probe_bwrap_runtime_sandbox() {
                    Ok(ver) => (true, format!("active ({ver}, policy: required)")),
                    Err(reason) => (false, format!("unavailable (required): {reason}")),
                }
            }
        }
        OsIsolationMode::Auto => {
            #[cfg(target_os = "macos")]
            {
                if auto_seatbelt_available() {
                    (true, "active (macOS Seatbelt, auto)".into())
                } else {
                    (false, "host shell (macOS Seatbelt unavailable)".into())
                }
            }
            #[cfg(not(target_os = "macos"))]
            {
                if auto_bwrap_available() {
                    (true, "active (bubblewrap, auto)".into())
                } else {
                    (false, "host shell (bubblewrap unavailable)".into())
                }
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ShellIsolationInfo {
    pub sandboxed: bool,
    pub status: String,
    pub network_allowed: bool,
}

/// Snapshot current shell isolation capabilities for structured tool results and prompts.
pub fn current_shell_isolation_info() -> ShellIsolationInfo {
    let (sandboxed, status) = sandbox_status();
    let network_allowed = if sandboxed {
        std::env::var("CHAMP_ISOLATION_ALLOW_NETWORK")
            .ok()
            .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"))
    } else {
        true
    };
    ShellIsolationInfo {
        sandboxed,
        status,
        network_allowed,
    }
}

/// Compact badge for the TUI status bar: `(is_sandboxed, short_label)`.
pub fn sandbox_badge() -> (bool, &'static str) {
    let info = current_shell_isolation_info();
    if info.sandboxed {
        (true, "sandboxed")
    } else {
        (false, "unconfined")
    }
}

#[cfg(target_os = "macos")]
fn auto_seatbelt_available() -> bool {
    if std::env::var("CHAMP_SANDBOX_EXEC_BIN")
        .ok()
        .is_some_and(|s| !s.trim().is_empty())
    {
        return super::seatbelt::probe_seatbelt_isolation().is_ok();
    }
    static AUTO_SEATBELT: OnceLock<bool> = OnceLock::new();
    *AUTO_SEATBELT.get_or_init(|| super::seatbelt::probe_seatbelt_isolation().is_ok())
}

#[cfg(target_os = "linux")]
fn auto_bwrap_available() -> bool {
    // Cache only when using the default `bwrap` binary so tests overriding CHAMP_BWRAP_BIN
    // observe their override cleanly.
    if std::env::var("CHAMP_BWRAP_BIN")
        .ok()
        .is_some_and(|s| !s.trim().is_empty())
    {
        return probe_bwrap_runtime_sandbox().is_ok();
    }
    static AUTO_AVAILABLE: OnceLock<bool> = OnceLock::new();
    *AUTO_AVAILABLE.get_or_init(|| probe_bwrap_runtime_sandbox().is_ok())
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn auto_bwrap_available() -> bool {
    false
}

#[cfg(target_os = "linux")]
fn configured_bwrap_bin() -> String {
    std::env::var("CHAMP_BWRAP_BIN")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "bwrap".to_string())
}

pub fn probe_bwrap_isolation() -> Result<String, String> {
    #[cfg(not(target_os = "linux"))]
    {
        return Err(format!(
            "OS shell sandboxing is currently Linux-only (bubblewrap); {} has no built-in sandbox backend yet, so commands run unconfined",
            std::env::consts::OS
        ));
    }
    #[cfg(target_os = "linux")]
    {
        let bwrap_bin = configured_bwrap_bin();
        let out = std::process::Command::new(&bwrap_bin)
            .arg("--version")
            .output()
            .map_err(|e| {
                format!(
                    "`{bwrap_bin}` unavailable ({e}). Install bubblewrap or explicitly set CHAMP_REQUIRE_OS_ISOLATION=0 to opt out"
                )
            })?;
        if !out.status.success() {
            return Err(format!(
                "`{bwrap_bin} --version` failed with status {}. Install bubblewrap or explicitly set CHAMP_REQUIRE_OS_ISOLATION=0 to opt out",
                out.status
            ));
        }
        let ver = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if !ver.to_ascii_lowercase().contains("bubblewrap") {
            return Err(format!(
                "`{bwrap_bin} --version` did not identify bubblewrap (got `{ver}`)"
            ));
        }
        Ok(ver)
    }
}

pub fn probe_bwrap_runtime_sandbox() -> Result<String, String> {
    let ver = probe_bwrap_isolation()?;
    #[cfg(target_os = "linux")]
    {
        let bwrap_bin = configured_bwrap_bin();
        let mut cmd = std::process::Command::new(&bwrap_bin);
        cmd.args(["--unshare-all", "--die-with-parent", "--new-session"]);
        for ro in ["/usr", "/bin", "/lib", "/lib64", "/sbin"] {
            if Path::new(ro).exists() {
                cmd.args(["--ro-bind", ro, ro]);
            }
        }
        cmd.args([
            "--dev", "/dev", "--proc", "/proc", "--tmpfs", "/tmp", "--", "true",
        ]);
        let out = cmd
            .output()
            .map_err(|e| format!("{ver}: runtime probe failed ({e})"))?;
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
            return Err(format!(
                "{ver} installed, but namespace sandbox failed ({err}). Enable unprivileged user namespaces or configure AppArmor for bwrap"
            ));
        }
    }
    Ok(ver)
}

pub fn build_shell_command_std(
    workspace: &Path,
    command: &str,
) -> Result<std::process::Command, String> {
    build_shell_command_std_in_dir(workspace, None, command)
}

pub fn build_shell_command_std_in_dir(
    workspace: &Path,
    cwd: Option<&Path>,
    command: &str,
) -> Result<std::process::Command, String> {
    let canon_ws = canonical_workspace(workspace);
    let effective_cwd = match cwd {
        Some(dir) => {
            let canon_dir = dir
                .canonicalize()
                .map_err(|e| format!("invalid cwd {}: {e}", dir.display()))?;
            if !canon_dir.starts_with(&canon_ws) {
                return Err(format!("cwd escapes workspace: {}", dir.display()));
            }
            if !canon_dir.is_dir() {
                return Err(format!("cwd is not a directory: {}", dir.display()));
            }
            canon_dir
        }
        None => canon_ws.clone(),
    };
    let mode = os_isolation_mode();
    let allow_network = std::env::var("CHAMP_ISOLATION_ALLOW_NETWORK")
        .ok()
        .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));

    #[cfg(target_os = "macos")]
    {
        let use_seatbelt = match mode {
            OsIsolationMode::Disabled => false,
            OsIsolationMode::Required => {
                let _ = super::seatbelt::probe_seatbelt_isolation().map_err(|reason| {
                    format!(
                        "OS isolation required (CHAMP_REQUIRE_OS_ISOLATION=1), failing closed: {reason}"
                    )
                })?;
                true
            }
            OsIsolationMode::Auto => {
                if !auto_seatbelt_available() {
                    let detail = super::seatbelt::probe_seatbelt_isolation()
                        .err()
                        .unwrap_or_else(|| "sandbox-exec unavailable".into());
                    return Err(format!(
                        "OS isolation unavailable in Auto mode on macOS; refusing to run shell on the host: {detail}. Set CHAMP_REQUIRE_OS_ISOLATION=0 to opt out."
                    ));
                }
                true
            }
        };
        if use_seatbelt {
            return Ok(super::seatbelt::build_seatbelt_command_in_dir(
                &canon_ws,
                Some(&effective_cwd),
                command,
                allow_network,
            ));
        }
    }

    let use_bwrap = match mode {
        OsIsolationMode::Disabled => false,
        OsIsolationMode::Required => {
            #[cfg(target_os = "macos")]
            {
                false
            }
            #[cfg(not(target_os = "macos"))]
            {
                probe_bwrap_runtime_sandbox().map_err(|reason| {
                    format!("OS isolation required (CHAMP_REQUIRE_OS_ISOLATION=1), failing closed: {reason}")
                })?;
                true
            }
        }
        OsIsolationMode::Auto => {
            #[cfg(target_os = "linux")]
            {
                if !auto_bwrap_available() {
                    let detail = probe_bwrap_runtime_sandbox()
                        .err()
                        .unwrap_or_else(|| "runtime probe unavailable".into());
                    return Err(format!(
                        "OS isolation unavailable in Auto mode; refusing to run shell on the host: {detail}. Install bubblewrap or explicitly set CHAMP_REQUIRE_OS_ISOLATION=0 to opt out."
                    ));
                }
                true
            }
            #[cfg(not(target_os = "linux"))]
            {
                false
            }
        }
    };
    if use_bwrap {
        #[cfg(target_os = "linux")]
        {
            let bwrap_bin = configured_bwrap_bin();
            let mut cmd = std::process::Command::new(bwrap_bin);
            cmd.args(["--unshare-all", "--die-with-parent", "--new-session"]);
            if allow_network {
                cmd.arg("--share-net");
            }
            for ro in [
                "/usr",
                "/bin",
                "/lib",
                "/lib64",
                "/sbin",
                "/etc/ssl/certs",
                "/etc/resolv.conf",
            ] {
                if Path::new(ro).exists() {
                    cmd.args(["--ro-bind", ro, ro]);
                }
            }
            cmd.args(["--dev", "/dev", "--proc", "/proc", "--tmpfs", "/tmp"]);
            let ws_str = canon_ws.to_string_lossy().into_owned();
            let cwd_str = effective_cwd.to_string_lossy().into_owned();
            cmd.args(["--bind", &ws_str, &ws_str]);
            for sub in [".champ", ".git/hooks"] {
                let p = canon_ws.join(sub);
                if p.exists() {
                    let ps = p.to_string_lossy().into_owned();
                    cmd.args(["--ro-bind", &ps, &ps]);
                }
            }
            if let Ok(home) = std::env::var("HOME") {
                for sub in [".cargo", ".rustup", ".nvm", ".local"] {
                    let p = std::path::Path::new(&home).join(sub);
                    if p.exists() {
                        let ps = p.to_string_lossy().into_owned();
                        cmd.args(["--ro-bind", &ps, &ps]);
                    }
                }
            }
            cmd.args(["--chdir", &cwd_str, "--", "sh", "-c", command]);
            cmd.current_dir(&effective_cwd);
            crate::security::strip_sensitive_env_std(&mut cmd);
            return Ok(cmd);
        }
    }

    #[cfg(windows)]
    let mut cmd = {
        let mut c = std::process::Command::new("cmd");
        c.arg("/C").arg(command);
        c
    };
    #[cfg(not(windows))]
    let mut cmd = {
        let mut c = std::process::Command::new("sh");
        c.arg("-c").arg(command);
        c
    };
    cmd.current_dir(&effective_cwd);
    crate::security::strip_sensitive_env_std(&mut cmd);
    Ok(cmd)
}

pub fn build_shell_command(
    workspace: &Path,
    command: &str,
) -> Result<tokio::process::Command, String> {
    build_shell_command_in_dir(workspace, None, command)
}

pub fn build_shell_command_in_dir(
    workspace: &Path,
    cwd: Option<&Path>,
    command: &str,
) -> Result<tokio::process::Command, String> {
    let std_cmd = build_shell_command_std_in_dir(workspace, cwd, command)?;
    let mut cmd = tokio::process::Command::from(std_cmd);
    cmd.kill_on_drop(true);
    #[cfg(unix)]
    unsafe {
        cmd.pre_exec(|| {
            libc::setpgid(0, 0);
            Ok(())
        });
    }
    Ok(cmd)
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct HostShellOptOut {
        _lock: std::sync::MutexGuard<'static, ()>,
        previous: Option<std::ffi::OsString>,
    }

    impl Drop for HostShellOptOut {
        fn drop(&mut self) {
            if let Some(value) = self.previous.take() {
                std::env::set_var("CHAMP_REQUIRE_OS_ISOLATION", value);
            } else {
                std::env::remove_var("CHAMP_REQUIRE_OS_ISOLATION");
            }
        }
    }

    fn host_shell_opt_out() -> HostShellOptOut {
        let lock = crate::security::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let previous = std::env::var_os("CHAMP_REQUIRE_OS_ISOLATION");
        std::env::set_var("CHAMP_REQUIRE_OS_ISOLATION", "0");
        HostShellOptOut {
            _lock: lock,
            previous,
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn auto_isolation_fails_closed_when_bwrap_is_unavailable() {
        struct Restore(Vec<(&'static str, Option<std::ffi::OsString>)>);
        impl Drop for Restore {
            fn drop(&mut self) {
                for (key, value) in self.0.drain(..) {
                    if let Some(value) = value {
                        std::env::set_var(key, value);
                    } else {
                        std::env::remove_var(key);
                    }
                }
            }
        }
        let _env_guard = crate::security::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let _restore = Restore(
            ["CHAMP_REQUIRE_OS_ISOLATION", "CHAMP_BWRAP_BIN"]
                .into_iter()
                .map(|key| (key, std::env::var_os(key)))
                .collect(),
        );
        std::env::set_var("CHAMP_BWRAP_BIN", "/definitely/missing/champ-bwrap");
        std::env::remove_var("CHAMP_REQUIRE_OS_ISOLATION");
        let ws = std::env::temp_dir();
        assert!(
            build_shell_command_std(&ws, "true").is_err(),
            "Auto must never silently run the host shell when bwrap is unavailable"
        );

        std::env::set_var("CHAMP_REQUIRE_OS_ISOLATION", "0");
        assert!(build_shell_command_std(&ws, "true").is_ok());

        std::env::set_var("CHAMP_REQUIRE_OS_ISOLATION", "1");
        assert!(build_shell_command_std(&ws, "true").is_err());
    }

    async fn wait_for_job(
        mgr: &JobManager,
        id: &str,
        predicate: impl Fn(&JobSnapshot) -> bool,
    ) -> (JobSnapshot, String) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            let pair = mgr.read(id, None, None).unwrap();
            if predicate(&pair.0) || std::time::Instant::now() >= deadline {
                return pair;
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
    }

    #[tokio::test]
    async fn runs_reads_and_completes_background_job() {
        let _host_shell = host_shell_opt_out();
        let mgr = Arc::new(JobManager::new());
        let ws = std::env::temp_dir();
        let snap = mgr.start(&ws, "echo hello-bg && sleep 0.05").await.unwrap();
        assert!(snap.id.starts_with("job-"));
        let (latest, out) = wait_for_job(&mgr, &snap.id, |j| j.status != "running").await;
        assert_eq!(latest.status, "completed");
        assert!(out.contains("hello-bg"));
    }

    #[tokio::test]
    async fn rejects_jobs_over_max_active_cap() {
        let _host_shell = host_shell_opt_out();
        std::env::set_var("CHAMP_MAX_ACTIVE_JOBS", "2");
        let mgr = Arc::new(JobManager::new());
        let ws = std::env::temp_dir();
        let _ = mgr.start(&ws, "sleep 30").await.unwrap();
        let _ = mgr.start(&ws, "sleep 30").await.unwrap();
        let third = mgr.start(&ws, "sleep 30").await;
        std::env::remove_var("CHAMP_MAX_ACTIVE_JOBS");
        assert!(third.is_err());
        let _ = mgr.kill_all();
    }

    #[tokio::test]
    async fn kills_background_job_at_wall_clock_timeout() {
        let _host_shell = host_shell_opt_out();
        std::env::set_var("CHAMP_JOB_WALL_CLOCK_TIMEOUT_SECS", "2");
        let mgr = Arc::new(JobManager::new());
        let ws = std::env::temp_dir();
        let snap = mgr.start(&ws, "sleep 3600").await.unwrap();
        let (after, _) = wait_for_job(&mgr, &snap.id, |j| j.status == "timed_out").await;
        std::env::remove_var("CHAMP_JOB_WALL_CLOCK_TIMEOUT_SECS");
        assert_eq!(after.status, "timed_out");
    }

    #[tokio::test]
    async fn kills_long_running_background_job() {
        let _host_shell = host_shell_opt_out();
        let mgr = Arc::new(JobManager::new());
        let ws = std::env::temp_dir();
        let snap = mgr.start(&ws, "sleep 30").await.unwrap();
        let killed = mgr.kill(&snap.id).unwrap();
        assert!(killed.status == "killing" || killed.status == "killed");
        let (after, _) = wait_for_job(&mgr, &snap.id, |j| j.status == "killed").await;
        assert_eq!(after.status, "killed");
    }

    #[tokio::test]
    async fn kill_workspace_terminates_active_jobs() {
        let _host_shell = host_shell_opt_out();
        let mgr = Arc::new(JobManager::new());
        let ws = std::env::temp_dir().join(format!("champ-jobs-ws-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&ws);
        let snap = mgr.start(&ws, "sleep 60").await.unwrap();
        assert_eq!(snap.status, "running");
        let killed = mgr.kill_workspace(&ws);
        assert!(killed >= 1);
        let (after, _) = wait_for_job(&mgr, &snap.id, |j| j.status == "killed").await;
        assert_eq!(after.status, "killed");
        let _ = std::fs::remove_dir_all(&ws);
    }

    #[tokio::test]
    async fn kill_owner_only_terminates_matching_owner_jobs() {
        let _host_shell = host_shell_opt_out();
        let mgr = Arc::new(JobManager::new());
        let ws = std::env::temp_dir().join(format!("champ-jobs-owner-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&ws);
        let parent_job = mgr
            .start_owned(&ws, Some("parent-agent"), "sleep 60")
            .await
            .unwrap();
        let child_job = mgr
            .start_owned(&ws, Some("child-agent"), "sleep 60")
            .await
            .unwrap();
        assert_eq!(parent_job.owner_id.as_deref(), Some("parent-agent"));
        assert_eq!(child_job.owner_id.as_deref(), Some("child-agent"));

        let killed = mgr.kill_owner("child-agent");
        assert_eq!(killed, 1);

        let (child_after, _) = wait_for_job(&mgr, &child_job.id, |j| j.status == "killed").await;
        assert_eq!(child_after.status, "killed");
        let (parent_after, _) = mgr
            .read_in_workspace(&ws, &parent_job.id, None, None)
            .unwrap();
        assert_eq!(parent_after.status, "running");

        let _ = mgr.kill_owner("parent-agent");
        let _ = std::fs::remove_dir_all(&ws);
    }

    #[tokio::test]
    async fn log_truncates_and_concurrent_kill_all_terminates_jobs_and_children() {
        let _host_shell = host_shell_opt_out();
        std::env::set_var("CHAMP_MAX_ACTIVE_JOBS", "8");
        let mgr = Arc::new(JobManager::new());
        let ws = std::env::temp_dir();

        // 1. Log truncation ring (> 512 KiB)
        #[cfg(windows)]
        let flood_cmd = "powershell -NoProfile -InputFormat None -Command 'x'*700000";
        #[cfg(not(windows))]
        let flood_cmd = "python3 -c 'print(\"x\" * 700000)'";
        let flood_snap = mgr.start(&ws, flood_cmd).await.unwrap();
        let (latest, text) = wait_for_job(&mgr, &flood_snap.id, |j| {
            j.truncated && j.status != "running"
        })
        .await;
        assert!(
            latest.truncated,
            "expected truncated log for `{flood_cmd}` (status={}, exit={:?}, bytes={}, sample={:?})",
            latest.status,
            latest.exit_code,
            latest.output_bytes,
            &text[..text.len().min(300)]
        );
        assert!(latest.output_bytes <= MAX_LOG_BYTES);
        assert!(text.len() <= MAX_LOG_BYTES + 1);

        // 2. Concurrent termination across multiple jobs with child sub-processes
        #[cfg(windows)]
        let sleep_cmd = "ping -n 31 127.0.0.1 >nul";
        #[cfg(not(windows))]
        let sleep_cmd = "sleep 30 & wait";
        let mut ids = Vec::new();
        for _ in 0..5 {
            let s = mgr.start(&ws, sleep_cmd).await.unwrap();
            ids.push(s.id);
        }
        let killed = mgr.kill_all();
        assert!(killed >= 5);
        for id in ids {
            let (st, _) = wait_for_job(&mgr, &id, |j| j.status == "killed").await;
            assert_eq!(st.status, "killed");
        }
        std::env::remove_var("CHAMP_MAX_ACTIVE_JOBS");
    }

    #[test]
    fn os_isolation_mode_resolution() {
        assert_eq!(
            resolve_os_isolation_mode_from_value(None),
            OsIsolationMode::Auto
        );
        assert_eq!(
            resolve_os_isolation_mode_from_value(Some("")),
            OsIsolationMode::Auto
        );
        assert_eq!(
            resolve_os_isolation_mode_from_value(Some("1")),
            OsIsolationMode::Required
        );
        assert_eq!(
            resolve_os_isolation_mode_from_value(Some("true")),
            OsIsolationMode::Required
        );
        assert_eq!(
            resolve_os_isolation_mode_from_value(Some("0")),
            OsIsolationMode::Disabled
        );
        assert_eq!(
            resolve_os_isolation_mode_from_value(Some("false")),
            OsIsolationMode::Disabled
        );
    }

    #[test]
    fn killing_job_continues_consuming_active_capacity() {
        let mut map = HashMap::new();
        map.insert(
            "job-killing".to_string(),
            JobEntry {
                id: "job-killing".into(),
                seq: 1,
                workspace: PathBuf::from("."),
                owner_id: None,
                command: "sleep 10".into(),
                status: "killing".into(),
                pid: Some(1234),
                exit_code: None,
                started_at: 0,
                deadline_at: None,
                log: Vec::new(),
                truncated: false,
                kill_requested: true,
                kill_tx: None,
            },
        );
        map.insert(
            "job-done".to_string(),
            JobEntry {
                id: "job-done".into(),
                seq: 2,
                workspace: PathBuf::from("."),
                owner_id: None,
                command: "echo ok".into(),
                status: "completed".into(),
                pid: Some(1235),
                exit_code: Some(0),
                started_at: 0,
                deadline_at: None,
                log: Vec::new(),
                truncated: false,
                kill_requested: false,
                kill_tx: None,
            },
        );
        assert_eq!(count_active_locked(&map), 1);
    }
}
