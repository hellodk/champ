//! Background shell job lifecycle manager (list, read logs, kill).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Serialize;
use tokio::io::AsyncReadExt;

const MAX_LOG_BYTES: usize = 512 * 1024;
const MAX_COMPLETED_JOBS: usize = 100;

#[derive(Debug, Clone, Serialize)]
pub struct JobSnapshot {
    pub id: String,
    pub workspace: String,
    pub command: String,
    pub status: String,
    pub pid: Option<u32>,
    pub exit_code: Option<i32>,
    pub started_at: u64,
    pub truncated: bool,
    pub output_bytes: usize,
}

struct JobEntry {
    id: String,
    workspace: PathBuf,
    command: String,
    status: String,
    pid: Option<u32>,
    exit_code: Option<i32>,
    started_at: u64,
    log: Vec<u8>,
    truncated: bool,
    kill_tx: Option<tokio::sync::oneshot::Sender<()>>,
}

impl JobEntry {
    fn snapshot(&self) -> JobSnapshot {
        JobSnapshot {
            id: self.id.clone(),
            workspace: self.workspace.display().to_string(),
            command: self.command.clone(),
            status: self.status.clone(),
            pid: self.pid,
            exit_code: self.exit_code,
            started_at: self.started_at,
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
    seq: Mutex<u64>,
}

impl JobManager {
    pub fn new() -> Self {
        Self {
            jobs: Mutex::new(HashMap::new()),
            seq: Mutex::new(0),
        }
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
        let mut cmd = build_shell_command(workspace, command);
        cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
        let mut child = cmd.spawn().map_err(|e| format!("failed to spawn job: {e}"))?;
        let pid = child.id();

        let id = {
            let mut s = self.seq.lock().expect("seq lock");
            *s += 1;
            format!("job-{}-{}", now_secs(), *s)
        };
        let (kill_tx, mut kill_rx) = tokio::sync::oneshot::channel::<()>();

        let entry = JobEntry {
            id: id.clone(),
            workspace: workspace.to_path_buf(),
            command: command.to_string(),
            status: "running".into(),
            pid,
            exit_code: None,
            started_at: now_secs(),
            log: Vec::new(),
            truncated: false,
            kill_tx: Some(kill_tx),
        };
        let snap = entry.snapshot();
        {
            let mut map = self.jobs.lock().expect("jobs lock");
            map.insert(id.clone(), entry);
        }

        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        let mgr_out = Arc::clone(self);
        let id_out = id.clone();
        if let Some(mut out) = stdout {
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
                while let Ok(n) = out.read(&mut buf).await {
                    if n == 0 {
                        break;
                    }
                    let mut map = mgr_out.jobs.lock().expect("jobs lock");
                    if let Some(j) = map.get_mut(&id_out) {
                        j.append_bytes(&buf[..n]);
                    }
                }
            });
        }
        let mgr_err = Arc::clone(self);
        let id_err = id.clone();
        if let Some(mut err) = stderr {
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
                while let Ok(n) = err.read(&mut buf).await {
                    if n == 0 {
                        break;
                    }
                    let mut map = mgr_err.jobs.lock().expect("jobs lock");
                    if let Some(j) = map.get_mut(&id_err) {
                        j.append_bytes(&buf[..n]);
                    }
                }
            });
        }

        let mgr_wait = Arc::clone(self);
        let id_wait = id.clone();
        tokio::spawn(async move {
            let killed = tokio::select! {
                res = child.wait() => {
                    let code = res.ok().and_then(|s| s.code());
                    let mut map = mgr_wait.jobs.lock().expect("jobs lock");
                    if let Some(j) = map.get_mut(&id_wait) {
                        j.exit_code = code;
                        j.status = if code == Some(0) { "completed" } else { "failed" }.into();
                        j.kill_tx = None;
                    }
                    false
                }
                _ = &mut kill_rx => {
                    let _ = child.kill().await;
                    let code = child.wait().await.ok().and_then(|s| s.code());
                    let mut map = mgr_wait.jobs.lock().expect("jobs lock");
                    if let Some(j) = map.get_mut(&id_wait) {
                        j.exit_code = code;
                        j.status = "killed".into();
                        j.kill_tx = None;
                    }
                    true
                }
            };
            let _ = killed;
        });

        Ok(snap)
    }

    pub fn list(&self, workspace: Option<&Path>) -> Vec<JobSnapshot> {
        let map = self.jobs.lock().expect("jobs lock");
        let mut out: Vec<JobSnapshot> = map
            .values()
            .filter(|j| workspace.is_none_or(|ws| j.workspace == ws))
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
        let map = self.jobs.lock().expect("jobs lock");
        let entry = map
            .get(id)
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
        let mut map = self.jobs.lock().expect("jobs lock");
        let entry = map
            .get_mut(id)
            .ok_or_else(|| format!("unknown background job: {id}"))?;
        if let Some(tx) = entry.kill_tx.take() {
            terminate_process_group(entry.pid);
            let _ = tx.send(());
            entry.status = "killing".into();
        }
        Ok(entry.snapshot())
    }

    pub fn kill_workspace(&self, workspace: &Path) -> usize {
        let mut map = self.jobs.lock().expect("jobs lock");
        let mut count = 0usize;
        for entry in map.values_mut() {
            if entry.workspace == workspace {
                if let Some(tx) = entry.kill_tx.take() {
                    terminate_process_group(entry.pid);
                    let _ = tx.send(());
                    entry.status = "killing".into();
                    count += 1;
                }
            }
        }
        prune_completed_locked(&mut map);
        count
    }

    pub fn kill_all(&self) -> usize {
        let mut map = self.jobs.lock().expect("jobs lock");
        let mut count = 0usize;
        for entry in map.values_mut() {
            if let Some(tx) = entry.kill_tx.take() {
                terminate_process_group(entry.pid);
                let _ = tx.send(());
                entry.status = "killing".into();
                count += 1;
            }
        }
        prune_completed_locked(&mut map);
        count
    }
}

fn prune_completed_locked(map: &mut HashMap<String, JobEntry>) {
    let completed: Vec<(u64, String)> = map
        .iter()
        .filter(|(_, e)| e.kill_tx.is_none() && e.status != "running")
        .map(|(k, e)| (e.started_at, k.clone()))
        .collect();
    if completed.len() <= MAX_COMPLETED_JOBS {
        return;
    }
    let mut sorted = completed;
    sorted.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)));
    let excess = sorted.len() - MAX_COMPLETED_JOBS;
    for (_, id) in sorted.into_iter().take(excess) {
        map.remove(&id);
    }
}

fn terminate_process_group(pid: Option<u32>) {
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
    #[cfg(not(unix))]
    let _ = pid;
}

pub fn build_shell_command(workspace: &Path, command: &str) -> tokio::process::Command {
    #[cfg(windows)]
    let mut cmd = {
        let mut c = tokio::process::Command::new("cmd");
        c.arg("/C").arg(command);
        c
    };
    #[cfg(not(windows))]
    let mut cmd = {
        let mut c = tokio::process::Command::new("sh");
        c.arg("-c").arg(command);
        c
    };
    cmd.current_dir(workspace).kill_on_drop(true);
    #[cfg(unix)]
    unsafe {
        cmd.pre_exec(|| {
            libc::setpgid(0, 0);
            Ok(())
        });
    }
    crate::security::strip_sensitive_env_tokio(&mut cmd);
    cmd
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

    #[tokio::test]
    async fn runs_reads_and_completes_background_job() {
        let mgr = Arc::new(JobManager::new());
        let ws = std::env::temp_dir();
        let snap = mgr.start(&ws, "echo hello-bg && sleep 0.05").await.unwrap();
        assert!(snap.id.starts_with("job-"));
        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        let (latest, out) = mgr.read(&snap.id, None, None).unwrap();
        assert_eq!(latest.status, "completed");
        assert!(out.contains("hello-bg"));
    }

    #[tokio::test]
    async fn kills_long_running_background_job() {
        let mgr = Arc::new(JobManager::new());
        let ws = std::env::temp_dir();
        let snap = mgr.start(&ws, "sleep 30").await.unwrap();
        let killed = mgr.kill(&snap.id).unwrap();
        assert!(killed.status == "killing" || killed.status == "killed");
        tokio::time::sleep(std::time::Duration::from_millis(150)).await;
        let (after, _) = mgr.read(&snap.id, None, None).unwrap();
        assert_eq!(after.status, "killed");
    }

    #[tokio::test]
    async fn kill_workspace_terminates_active_jobs() {
        let mgr = Arc::new(JobManager::new());
        let ws = std::env::temp_dir().join(format!("champ-jobs-ws-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&ws);
        let snap = mgr.start(&ws, "sleep 60").await.unwrap();
        assert_eq!(snap.status, "running");
        let killed = mgr.kill_workspace(&ws);
        assert!(killed >= 1);
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        let (after, _) = mgr.read(&snap.id, None, None).unwrap();
        assert!(after.status == "killed" || after.status == "killing");
        let _ = std::fs::remove_dir_all(&ws);
    }

    #[tokio::test]
    async fn log_truncates_and_concurrent_kill_all_terminates_jobs_and_children() {
        let mgr = Arc::new(JobManager::new());
        let ws = std::env::temp_dir();

        // 1. Log truncation ring (> 512 KiB)
        let flood_snap = mgr
            .start(&ws, "python3 -c 'print(\"x\" * 700000)'")
            .await
            .unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(400)).await;
        let (latest, text) = mgr.read(&flood_snap.id, None, None).unwrap();
        assert!(latest.truncated);
        assert!(latest.output_bytes <= MAX_LOG_BYTES);
        assert!(text.len() <= MAX_LOG_BYTES + 1);

        // 2. Concurrent termination across multiple jobs with child sub-processes
        let mut ids = Vec::new();
        for _ in 0..5 {
            let s = mgr.start(&ws, "sleep 30 & wait").await.unwrap();
            ids.push(s.id);
        }
        let killed = mgr.kill_all();
        assert!(killed >= 5);
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        for id in ids {
            let (st, _) = mgr.read(&id, None, None).unwrap();
            assert_eq!(st.status, "killed");
        }
    }
}
