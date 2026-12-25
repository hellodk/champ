//! SSH remote workspace parsing, preflight probes, remote tool execution, and structured dependency remediation.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::doctor_cmd::{check_openssh_meets_min, parse_openssh_version};

/// Maximum bytes captured from a single remote SSH command's stdout or stderr.
pub const MAX_REMOTE_OUTPUT_BYTES: usize = 512 * 1024;
/// Default timeout for remote SSH commands when `CHAMP_SHELL_TIMEOUT_SECS` is unset.
const DEFAULT_REMOTE_CMD_TIMEOUT_SECS: u64 = 120;

static ACTIVE_SSH_CLEANUP: Mutex<Option<SshTarget>> = Mutex::new(None);

/// Register the active SSH session target so signal handlers can unmount `sshfs` and close ControlMaster.
pub fn register_active_ssh_cleanup(target: Option<SshTarget>) {
    if let Ok(mut guard) = ACTIVE_SSH_CLEANUP.lock() {
        *guard = target;
    }
}

/// Tear down any active SSH `sshfs` mount and `ControlMaster` socket (idempotent, safe from signal handlers).
pub fn cleanup_active_ssh_session() {
    let target = ACTIVE_SSH_CLEANUP.lock().ok().and_then(|mut g| g.take());
    if let Some(t) = target {
        if let Some(ref mount_dir) = t.mount_point {
            unmount_sshfs(mount_dir);
            let _ = std::fs::remove_dir(mount_dir);
        }
        if let Some(ref sock) = t.control_path {
            close_control_master(&t, sock);
            let _ = std::fs::remove_file(sock);
        }
    }
}

/// When `workspace` is a local `sshfs` mount point (`~/.champ/mounts/<id>` or `<tmp>/champ-mounts/<id>`),
/// redirect `.champ/` metadata (audit logs, sessions, checkpoints) to a local state directory
/// (`~/.champ/remote-state/<id>`) so Champ never pollutes or fails on remote production directories.
pub fn effective_local_state_dir(workspace: &Path) -> PathBuf {
    let home_mounts = std::env::var("HOME")
        .map(PathBuf::from)
        .map(|h| h.join(".champ").join("mounts"))
        .ok();
    let tmp_mounts = std::env::temp_dir().join("champ-mounts");

    let mount_leaf = home_mounts
        .as_ref()
        .and_then(|base| workspace.strip_prefix(base).ok())
        .or_else(|| workspace.strip_prefix(&tmp_mounts).ok())
        .and_then(|rel| rel.components().next())
        .map(|c| c.as_os_str().to_string_lossy().to_string());

    if let Some(leaf) = mount_leaf {
        let base = std::env::var("HOME")
            .map(PathBuf::from)
            .map(|h| h.join(".champ").join("remote-state"))
            .unwrap_or_else(|_| std::env::temp_dir().join("champ-remote-state"));
        let dir = base.join(leaf);
        let _ = std::fs::create_dir_all(&dir);
        return dir;
    }
    workspace.to_path_buf()
}

const SSH_SAFE_ENV_ALLOWLIST: &[&str] = &[
    "PATH",
    "HOME",
    "USER",
    "LOGNAME",
    "SHELL",
    "TERM",
    "LANG",
    "LC_ALL",
    "LC_CTYPE",
    "TMPDIR",
    "TMP",
    "TEMP",
    "SSH_AUTH_SOCK",
    "SSH_AGENT_PID",
    "SystemRoot",
    "SYSTEMROOT",
    "USERPROFILE",
    "APPDATA",
    "LOCALAPPDATA",
    "WINDIR",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SshTarget {
    pub user: String,
    pub host: String,
    pub port: Option<u16>,
    pub remote_path: String,
    pub display_uri: String,
    pub control_path: Option<PathBuf>,
    pub mount_point: Option<PathBuf>,
}

impl SshTarget {
    /// Returns `user@host` when a user was specified, or `host` for `~/.ssh/config` aliases.
    pub fn ssh_destination(&self) -> String {
        if self.user.is_empty() {
            self.host.clone()
        } else {
            format!("{}@{}", self.user, self.host)
        }
    }

    pub fn is_mounted(&self) -> bool {
        self.mount_point.is_some()
    }
}

/// Active SSH ControlMaster + optional `sshfs` mount lifecycle guard.
/// Call `close()` explicitly before `std::process::exit()` (since `exit()` skips `Drop`).
#[derive(Debug)]
pub struct SshWorkspaceSession {
    pub target: SshTarget,
    pub metrics: SshTransportMetrics,
    closed: bool,
}

impl SshWorkspaceSession {
    pub fn close(&mut self) {
        if self.closed {
            return;
        }
        self.closed = true;
        register_active_ssh_cleanup(None);
        if let Some(ref mount_dir) = self.target.mount_point {
            unmount_sshfs(mount_dir);
            let _ = std::fs::remove_dir(mount_dir);
        }
        if let Some(ref sock) = self.target.control_path {
            close_control_master(&self.target, sock);
            let _ = std::fs::remove_file(sock);
        }
    }
}

impl Drop for SshWorkspaceSession {
    fn drop(&mut self) {
        self.close();
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SshTransportMetrics {
    pub target: SshTarget,
    pub openssh_version: String,
    pub latency_ms: u64,
    pub remote_branch: Option<String>,
    pub connected: bool,
    pub last_error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DependencyError {
    pub tool: String,
    pub detected_version: Option<String>,
    pub required_version: String,
    pub remediation_cmd: String,
}

pub fn is_ssh_workspace_spec(raw: &str) -> bool {
    raw.trim().starts_with("ssh://")
}

fn has_injection_chars(s: &str) -> bool {
    s.chars().any(|c| c.is_control() || c.is_whitespace()) || s.starts_with('-')
}

fn has_path_control_chars(s: &str) -> bool {
    s.chars().any(|c| c.is_control() || c == '\0')
}

fn canonical_display_uri(user: &str, host: &str, port: Option<u16>, remote_path: &str) -> String {
    let auth = if user.is_empty() {
        host.to_string()
    } else {
        format!("{user}@{host}")
    };
    let port_part = port.map(|p| format!(":{p}")).unwrap_or_default();
    let path = if remote_path.is_empty() || remote_path == "~" {
        String::new()
    } else if remote_path.starts_with('/') {
        remote_path.to_string()
    } else {
        format!("/{remote_path}")
    };
    format!("ssh://{auth}{port_part}{path}")
}

/// POSIX single-quote escape for remote shell paths (`'\"'\"'` idiom).
pub fn shell_quote_remote_path(path: &str) -> String {
    format!("'{}'", path.replace('\'', "'\"'\"'"))
}

/// Build a safe POSIX `cd` expression that expands `~` when targeting home.
pub fn shell_cd_remote_path(path: &str) -> String {
    if path.is_empty() || path == "~" {
        "cd ~".to_string()
    } else if let Some(rest) = path.strip_prefix("~/") {
        format!("cd ~/{}", shell_quote_remote_path(rest))
    } else {
        format!("cd {}", shell_quote_remote_path(path))
    }
}

/// Parse and strictly validate `ssh://[user@]host[:port][/path]` or SCP-style `user@host:path`.
pub fn parse_ssh_workspace_spec(raw: &str) -> Result<SshTarget, String> {
    let trimmed = raw.trim();
    if let Some(rest) = trimmed.strip_prefix("ssh://") {
        if rest.is_empty() {
            return Err("ssh:// target is empty".into());
        }
        let (auth, path_part) = match rest.find('/') {
            Some(idx) => (&rest[..idx], Some(&rest[idx + 1..])),
            None => (rest, None),
        };
        let (user, host_port) = match auth.split_once('@') {
            Some((u, hp)) => {
                if u.is_empty() || has_injection_chars(u) {
                    return Err("invalid ssh user".into());
                }
                (u.to_string(), hp)
            }
            None => (String::new(), auth),
        };
        let (host, port) = if let Some((h, p)) = host_port.rsplit_once(':') {
            if h.is_empty() || has_injection_chars(h) {
                return Err("invalid ssh host".into());
            }
            let port_num: u16 = p
                .parse()
                .map_err(|_| "ssh port must be 1..=65535".to_string())?;
            if port_num == 0 {
                return Err("ssh port must be 1..=65535".into());
            }
            (h.to_string(), Some(port_num))
        } else {
            if host_port.is_empty() || has_injection_chars(host_port) {
                return Err("invalid ssh host".into());
            }
            (host_port.to_string(), None)
        };

        let remote_path = match path_part {
            None => "~".to_string(),
            Some("") => "/".to_string(),
            Some(p) => {
                if has_injection_chars(p) {
                    return Err("invalid remote path".into());
                }
                if p == "~" || p.starts_with("~/") {
                    p.to_string()
                } else {
                    format!("/{p}")
                }
            }
        };

        let display_uri = canonical_display_uri(&user, &host, port, &remote_path);
        return Ok(SshTarget {
            user,
            host,
            port,
            remote_path,
            display_uri,
            control_path: None,
            mount_point: None,
        });
    }

    // SCP-style `user@host[:path]` (accepted when explicitly passed via `--ssh` / `--mount`).
    if !trimmed.contains("://") {
        if let Some((user, host_and_path)) = trimmed.split_once('@') {
            if user.is_empty() || has_injection_chars(user) {
                return Err("invalid ssh user".into());
            }
            let (host, remote_path) = match host_and_path.split_once(':') {
                Some((h, p)) => {
                    if h.is_empty() || has_injection_chars(h) {
                        return Err("invalid ssh host".into());
                    }
                    let rp = if p.is_empty() || p == "~" {
                        "~".to_string()
                    } else if has_injection_chars(p) {
                        return Err("invalid remote path".into());
                    } else if p.starts_with('/') || p.starts_with("~/") {
                        p.to_string()
                    } else {
                        format!("~/{p}")
                    };
                    (h.to_string(), rp)
                }
                None => {
                    if host_and_path.is_empty() || has_injection_chars(host_and_path) {
                        return Err("invalid ssh host".into());
                    }
                    (host_and_path.to_string(), "~".to_string())
                }
            };
            let display_uri = canonical_display_uri(user, &host, None, &remote_path);
            return Ok(SshTarget {
                user: user.to_string(),
                host,
                port: None,
                remote_path,
                display_uri,
                control_path: None,
                mount_point: None,
            });
        }
    }

    Err("workspace must use ssh://[user@]host[:port][/path] or user@host[:path]".into())
}

/// Ensure a tool-supplied relative path stays within the remote workspace root (used for writes/edits/deletes).
pub fn validate_remote_rel_path(rel: &str) -> Result<String, String> {
    let trimmed = rel.trim();
    if trimmed.is_empty() || trimmed == "." {
        return Ok(".".to_string());
    }
    if has_path_control_chars(trimmed) {
        return Err("remote path contains invalid control characters".into());
    }
    if trimmed.starts_with('/') || trimmed.starts_with('~') {
        return Err("remote path must be relative to the SSH workspace root".into());
    }
    if trimmed.starts_with('-') {
        return Err("remote path cannot start with '-'".into());
    }
    for segment in trimmed.split(['/', '\\']) {
        if segment == ".." {
            return Err("remote path traversal ('..') is not allowed".into());
        }
    }
    Ok(trimmed.replace('\\', "/"))
}

/// Validate a read-only remote path: allows either workspace-relative paths OR absolute system paths
/// (e.g. `/var/log/nginx/error.log`, `/etc/systemd/system/...`) for machine troubleshooting,
/// while still rejecting control chars, `..` traversal, and leading `-`.
pub fn validate_remote_read_path(path: &str) -> Result<String, String> {
    let trimmed = path.trim();
    if trimmed.is_empty() || trimmed == "." {
        return Ok(".".to_string());
    }
    if has_path_control_chars(trimmed) {
        return Err("remote path contains invalid control characters".into());
    }
    if trimmed.starts_with('-') {
        return Err("remote path cannot start with '-'".into());
    }
    if trimmed.starts_with('~') {
        return Err(
            "remote path cannot use '~'; use an absolute path or workspace-relative path".into(),
        );
    }
    for segment in trimmed.split(['/', '\\']) {
        if segment == ".." {
            return Err("remote path traversal ('..') is not allowed".into());
        }
    }
    Ok(trimmed.replace('\\', "/"))
}

/// Allowlist of safe read-only diagnostic commands permitted in `read-only` mode on SSH targets.
/// Rejects shell chaining, redirection, subshells, backgrounding, and mutating flags.
pub fn is_safe_read_only_diagnostic_cmd(command: &str) -> bool {
    let trimmed = command.trim();
    if trimmed.is_empty() {
        return false;
    }
    // Reject any shell chaining, redirection, command substitution, or control characters.
    for forbidden in [";", "&&", "||", "`", "$(", "${", ">", "<", "\n", "\r", "\0"] {
        if trimmed.contains(forbidden) {
            return false;
        }
    }
    // Reject backgrounding `&` (single `&` not part of `&&`).
    if trimmed.contains('&') {
        return false;
    }

    // Allow simple single-pipe chains where every segment is a known read-only diagnostic command.
    let segments: Vec<&str> = trimmed.split('|').collect();
    if segments.is_empty() || segments.len() > 6 {
        return false;
    }
    for seg in segments {
        let tokens: Vec<&str> = seg.split_whitespace().collect();
        let Some(&bin) = tokens.first() else {
            return false;
        };
        let args = &tokens[1..];
        let allowed = match bin {
            "ps" | "df" | "du" | "free" | "uptime" | "uname" | "hostname" | "whoami" | "id"
            | "date" | "ls" | "stat" | "file" | "cat" | "head" | "wc" | "sort" | "uniq" | "cut"
            | "tr" | "grep" | "egrep" | "fgrep" | "rg" | "zgrep" | "zcat" | "dmesg" | "ss"
            | "netstat" | "lsof" | "lsblk" | "lscpu" | "lsmod" | "env" | "printenv" | "ulimit" => {
                true
            }
            "tail" => !args
                .iter()
                .any(|a| *a == "-f" || *a == "-F" || a.starts_with("--follow")),
            "mount" => args.is_empty(),
            "journalctl" => !args.iter().any(|a| {
                *a == "-f"
                    || a.starts_with("--follow")
                    || a.starts_with("--vacuum")
                    || *a == "--rotate"
                    || *a == "--flush"
                    || *a == "--sync"
                    || *a == "--relinquish-var"
            }),
            "systemctl" => matches!(
                args.first().copied(),
                Some(
                    "status"
                        | "is-active"
                        | "is-failed"
                        | "is-enabled"
                        | "list-units"
                        | "list-unit-files"
                        | "list-timers"
                        | "list-sockets"
                        | "show"
                        | "cat"
                )
            ),
            "ip" => {
                args.iter().any(|a| {
                    matches!(
                        *a,
                        "a" | "addr" | "address" | "r" | "route" | "l" | "link" | "n" | "neigh"
                    )
                }) && !args.iter().any(|a| {
                    matches!(
                        *a,
                        "add" | "del" | "delete" | "set" | "flush" | "replace" | "change"
                    )
                })
            }
            "docker" => match args.first().copied() {
                Some("ps" | "inspect" | "images" | "info" | "version") => true,
                Some("logs") => !args.iter().any(|a| *a == "-f" || *a == "--follow"),
                Some("stats") => args.contains(&"--no-stream"),
                _ => false,
            },
            "kubectl" => match args.first().copied() {
                Some("get" | "describe" | "top" | "version" | "cluster-info") => {
                    !args.iter().any(|a| *a == "-w" || *a == "--watch")
                }
                Some("logs") => !args.iter().any(|a| *a == "-f" || *a == "--follow"),
                _ => false,
            },
            "git" => {
                matches!(
                    args.first().copied(),
                    Some("status" | "log" | "diff" | "show" | "branch" | "rev-parse" | "describe")
                ) && !args
                    .iter()
                    .any(|a| matches!(*a, "-D" | "-d" | "-m" | "-M" | "--delete"))
            }
            "nginx" => args == ["-t"] || args == ["-T"] || args == ["-v"] || args == ["-V"],
            "apachectl" | "httpd" => args == ["-t"] || args == ["-S"] || args == ["-M"],
            "haproxy" => args.contains(&"-c"),
            _ => false,
        };
        if !allowed {
            return false;
        }
    }
    true
}

pub fn openssh_install_remediation() -> &'static str {
    if cfg!(target_os = "macos") {
        "brew install openssh"
    } else if cfg!(target_os = "windows") {
        "Add-WindowsCapability -Online -Name OpenSSH.Client~~~~0.0.1.0"
    } else if std::path::Path::new("/etc/debian_version").exists() {
        "sudo apt update && sudo apt install -y openssh-client"
    } else {
        "sudo dnf install -y openssh-clients"
    }
}

pub fn format_missing_tool_remediation(tool: &str) -> DependencyError {
    let (required, cmd) = match tool {
        "ssh" | "openssh" => ("OpenSSH >= 8.4", openssh_install_remediation().to_string()),
        "sshfs" => (
            "sshfs (FUSE)",
            if cfg!(target_os = "macos") {
                "brew install --cask macfuse && brew install gromgit/fuse/sshfs-mac"
            } else if cfg!(target_os = "windows") {
                "winget install WinFsp.WinFsp SSHFS-Win.SSHFS-Win"
            } else if std::path::Path::new("/etc/debian_version").exists() {
                "sudo apt update && sudo apt install -y sshfs"
            } else {
                "sudo dnf install -y fuse-sshfs"
            }
            .to_string(),
        ),
        "git" => (
            "git",
            if cfg!(target_os = "macos") {
                "brew install git"
            } else if cfg!(target_os = "windows") {
                "winget install Git.Git"
            } else if std::path::Path::new("/etc/debian_version").exists() {
                "sudo apt install -y git"
            } else {
                "sudo dnf install -y git"
            }
            .to_string(),
        ),
        "rg" | "ripgrep" => (
            "ripgrep",
            if cfg!(target_os = "macos") {
                "brew install ripgrep"
            } else if cfg!(target_os = "windows") {
                "winget install BurntSushi.ripgrep.MSVC"
            } else if std::path::Path::new("/etc/debian_version").exists() {
                "sudo apt install -y ripgrep"
            } else {
                "sudo dnf install -y ripgrep"
            }
            .to_string(),
        ),
        "bwrap" | "bubblewrap" => (
            "bubblewrap (CHAMP_REQUIRE_OS_ISOLATION=1)",
            if cfg!(target_os = "macos") {
                "bubblewrap is not available on macOS — unset CHAMP_REQUIRE_OS_ISOLATION"
            } else if cfg!(target_os = "windows") {
                "bubblewrap is Linux-only — unset CHAMP_REQUIRE_OS_ISOLATION on Windows"
            } else if std::path::Path::new("/etc/debian_version").exists() {
                "sudo apt install -y bubblewrap"
            } else {
                "sudo dnf install -y bubblewrap"
            }
            .to_string(),
        ),
        "rust-analyzer" => (
            "rust-analyzer (Rust LSP)",
            "rustup component add rust-analyzer".to_string(),
        ),
        "typescript-language-server" => (
            "typescript-language-server (TypeScript LSP)",
            "npm install -g typescript-language-server typescript".to_string(),
        ),
        "pyright-langserver" => (
            "pyright-langserver (Python LSP)",
            "npm install -g pyright".to_string(),
        ),
        "gopls" => (
            "gopls (Go LSP)",
            "go install golang.org/x/tools/gopls@latest".to_string(),
        ),
        "keyring" | "secret-tool" | "libsecret" => (
            "OS Keyring (or --api-key-env)",
            if cfg!(target_os = "macos") {
                "Verify macOS Keychain access or pass --api-key-env <VAR>"
            } else if cfg!(target_os = "windows") {
                "Verify Windows Credential Manager or pass --api-key-env <VAR>"
            } else if std::path::Path::new("/etc/debian_version").exists() {
                "sudo apt install -y libsecret-tools gnome-keyring (or pass --api-key-env <VAR>)"
            } else {
                "sudo dnf install -y libsecret gnome-keyring (or pass --api-key-env <VAR>)"
            }
            .to_string(),
        ),
        other => (other, format!("install {other} for your OS")),
    };
    DependencyError {
        tool: tool.to_string(),
        detected_version: None,
        required_version: required.into(),
        remediation_cmd: cmd,
    }
}

pub fn format_dependency_error_message(err: &DependencyError) -> String {
    let detected = err
        .detected_version
        .as_deref()
        .map(|v| format!(" (detected: {v})"))
        .unwrap_or_default();
    format!(
        "{} missing or unsupported{detected}. Required: {}. Fix: {}",
        err.tool, err.required_version, err.remediation_cmd
    )
}

/// Convert a process spawn `io::Error` into actionable dependency remediation instead of raw `os error 2`.
pub fn format_spawn_error(tool: &str, err: &std::io::Error) -> String {
    if err.kind() == std::io::ErrorKind::NotFound {
        format_dependency_error_message(&format_missing_tool_remediation(tool))
    } else {
        format!("failed to start {tool}: {err}")
    }
}

fn configure_safe_ssh_env(cmd: &mut Command) {
    cmd.env_clear();
    for key in SSH_SAFE_ENV_ALLOWLIST {
        if let Ok(val) = std::env::var(key) {
            cmd.env(key, val);
        }
    }
}

fn ssh_base_args(target: &SshTarget) -> Vec<String> {
    let mut args = vec![
        "-T".into(),
        "-o".into(),
        "BatchMode=yes".into(),
        "-o".into(),
        "ConnectTimeout=10".into(),
    ];
    if let Some(ref sock) = target.control_path {
        args.push("-S".into());
        args.push(sock.to_string_lossy().to_string());
        args.push("-o".into());
        args.push("ControlMaster=no".into());
    }
    if let Some(p) = target.port {
        args.push("-p".into());
        args.push(p.to_string());
    }
    args.push("--".into());
    args.push(target.ssh_destination());
    args
}

fn format_ssh_failure(target: &SshTarget, stderr: &str) -> String {
    let trimmed = stderr.trim();
    let dest = target.ssh_destination();
    if trimmed.to_ascii_lowercase().contains("permission denied") {
        format!(
            "{trimmed}\nFix: verify your SSH credentials/password or configure key auth (`ssh-copy-id {dest}` / `ssh-add`)."
        )
    } else if trimmed.is_empty() {
        format!("SSH command failed against {}", target.display_uri)
    } else {
        trimmed.to_string()
    }
}

fn check_local_openssh() -> Result<String, DependencyError> {
    let mut ver_cmd = Command::new("ssh");
    ver_cmd.arg("-V");
    configure_safe_ssh_env(&mut ver_cmd);
    let version_out = ver_cmd
        .output()
        .map_err(|_| format_missing_tool_remediation("ssh"))?;
    let version_banner = String::from_utf8_lossy(if version_out.stderr.is_empty() {
        &version_out.stdout
    } else {
        &version_out.stderr
    })
    .trim()
    .to_string();

    if check_openssh_meets_min(&version_banner).is_err() {
        let detected = parse_openssh_version(&version_banner)
            .map(|(maj, min)| format!("{maj}.{min}"))
            .unwrap_or_else(|| version_banner.clone());
        return Err(DependencyError {
            tool: "openssh".into(),
            detected_version: Some(detected),
            required_version: ">= 8.4".into(),
            remediation_cmd: openssh_install_remediation().to_string(),
        });
    }
    Ok(version_banner)
}

fn build_control_socket_path(target: &SshTarget) -> PathBuf {
    // Keep Unix domain socket path well below macOS/Linux ~104-byte sun_path limit.
    let mut hasher = DefaultHasher::new();
    target.display_uri.hash(&mut hasher);
    std::process::id().hash(&mut hasher);
    let hash = hasher.finish();
    std::env::temp_dir().join(format!("champ-ssh-{}-{hash:08x}.sock", std::process::id()))
}

fn build_mount_point_path(target: &SshTarget) -> PathBuf {
    let slug: String = target
        .host
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .take(24)
        .collect();
    let mut hasher = DefaultHasher::new();
    target.display_uri.hash(&mut hasher);
    let hash = hasher.finish() & 0xffff_ffff;
    let base = std::env::var("HOME")
        .map(PathBuf::from)
        .map(|h| h.join(".champ").join("mounts"))
        .unwrap_or_else(|_| std::env::temp_dir().join("champ-mounts"));
    base.join(format!("{slug}-{}-{hash:08x}", std::process::id()))
}

/// Format `<dest>:<path>` for `sshfs`.
pub fn format_sshfs_remote_spec(target: &SshTarget) -> String {
    let dest = target.ssh_destination();
    let path = if target.remote_path.is_empty() || target.remote_path == "~" {
        String::new()
    } else if let Some(rest) = target.remote_path.strip_prefix("~/") {
        rest.to_string()
    } else {
        target.remote_path.clone()
    };
    format!("{dest}:{path}")
}

fn has_sshfs_binary() -> bool {
    let mut cmd = Command::new("sshfs");
    cmd.arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    configure_safe_ssh_env(&mut cmd);
    cmd.status().is_ok()
}

fn close_control_master(target: &SshTarget, sock: &Path) {
    let mut cmd = Command::new("ssh");
    cmd.args([
        "-S",
        &sock.to_string_lossy(),
        "-O",
        "exit",
        "-o",
        "BatchMode=yes",
    ]);
    if let Some(p) = target.port {
        cmd.arg("-p").arg(p.to_string());
    }
    cmd.arg("--").arg(target.ssh_destination());
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    configure_safe_ssh_env(&mut cmd);
    let _ = cmd.status();
}

fn unmount_sshfs(mount_dir: &Path) {
    let path_str = mount_dir.to_string_lossy().to_string();
    let candidates: &[(&str, &[&str])] = if cfg!(target_os = "macos") {
        &[("umount", &[]), ("diskutil", &["unmount", "force"])]
    } else {
        &[
            ("fusermount3", &["-u"]),
            ("fusermount", &["-u"]),
            ("umount", &[]),
        ]
    };
    for (bin, args) in candidates {
        let mut cmd = Command::new(bin);
        cmd.args(*args).arg(&path_str);
        cmd.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        configure_safe_ssh_env(&mut cmd);
        if let Ok(st) = cmd.status() {
            if st.success() {
                return;
            }
        }
    }
}

fn try_mount_sshfs(target: &SshTarget, sock: &Path) -> Result<PathBuf, String> {
    let mount_dir = build_mount_point_path(target);
    std::fs::create_dir_all(&mount_dir).map_err(|e| {
        format!(
            "failed to create mount directory {}: {e}",
            mount_dir.display()
        )
    })?;

    let remote_spec = format_sshfs_remote_spec(target);
    let sock_quoted = shell_quote_remote_path(&sock.to_string_lossy());
    let ssh_cmd_opt =
        format!("ssh_command=ssh -S {sock_quoted} -o ControlMaster=no -o BatchMode=yes");

    let mut cmd = Command::new("sshfs");
    cmd.arg(&remote_spec)
        .arg(&mount_dir)
        .arg("-o")
        .arg("reconnect,ServerAliveInterval=15,ServerAliveCountMax=3")
        .arg("-o")
        .arg(&ssh_cmd_opt);
    if let Some(p) = target.port {
        cmd.arg("-p").arg(p.to_string());
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    configure_safe_ssh_env(&mut cmd);

    let out = match cmd.output() {
        Ok(o) => o,
        Err(e) => {
            let _ = std::fs::remove_dir(&mount_dir);
            return Err(format_spawn_error("sshfs", &e));
        }
    };
    if out.status.success() {
        Ok(mount_dir)
    } else {
        let _ = std::fs::remove_dir(&mount_dir);
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        Err(if stderr.is_empty() {
            format!("sshfs failed to mount {remote_spec}")
        } else {
            stderr
        })
    }
}

/// Establish an authenticated SSH `ControlMaster` session (prompting interactively for password,
/// passphrase, 2FA, or host-key verification when `interactive == true`) and optionally mount the
/// remote workspace locally via `sshfs` over that same socket.
pub fn connect_ssh_workspace(
    target: &SshTarget,
    require_mount: bool,
    interactive: bool,
) -> Result<SshWorkspaceSession, String> {
    let version_banner = check_local_openssh().map_err(|d| format_dependency_error_message(&d))?;
    let sock = build_control_socket_path(target);
    let _ = std::fs::remove_file(&sock);

    let remote_probe = format!(
        "{} && pwd && (git rev-parse --abbrev-ref HEAD 2>/dev/null || true)",
        shell_cd_remote_path(&target.remote_path)
    );

    let mut args: Vec<String> = vec![
        "-T".into(),
        "-M".into(),
        "-S".into(),
        sock.to_string_lossy().to_string(),
        "-o".into(),
        "ControlPersist=10m".into(),
        "-o".into(),
        "ServerAliveInterval=30".into(),
        "-o".into(),
        "ServerAliveCountMax=3".into(),
        "-o".into(),
        "ConnectTimeout=15".into(),
    ];
    if !interactive {
        args.push("-o".into());
        args.push("BatchMode=yes".into());
    }
    if let Some(p) = target.port {
        args.push("-p".into());
        args.push(p.to_string());
    }
    args.push("--".into());
    args.push(target.ssh_destination());
    args.push(remote_probe);

    if interactive {
        eprintln!("champ: connecting to {} ...", target.display_uri);
    }

    let start = Instant::now();
    let mut cmd = Command::new("ssh");
    cmd.args(&args);
    configure_safe_ssh_env(&mut cmd);
    if interactive {
        // Inherit stdin/stderr so OpenSSH can prompt for password, key passphrase, 2FA, or known_hosts.
        cmd.stdin(Stdio::inherit())
            .stderr(Stdio::inherit())
            .stdout(Stdio::piped());
    } else {
        cmd.stdin(Stdio::null())
            .stderr(Stdio::piped())
            .stdout(Stdio::piped());
    }

    let output = cmd.output().map_err(|e| format_spawn_error("ssh", &e))?;
    let latency_ms = start.elapsed().as_millis() as u64;

    if !output.status.success() {
        let _ = std::fs::remove_file(&sock);
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format_ssh_failure(target, &stderr));
    }

    let stdout = String::from_utf8_lossy(&output.stdout);
    let mut lines = stdout.lines().map(str::trim).filter(|l| !l.is_empty());
    let _pwd = lines.next();
    let remote_branch = lines.next().filter(|b| !b.is_empty()).map(str::to_string);

    let mut live_target = target.clone();
    if sock.exists() {
        live_target.control_path = Some(sock.clone());
    }

    // Attempt sshfs mount over the authenticated ControlMaster socket (no second password prompt).
    if has_sshfs_binary() {
        if let Some(ref ctrl) = live_target.control_path {
            match try_mount_sshfs(&live_target, ctrl) {
                Ok(mount_dir) => {
                    if interactive {
                        eprintln!(
                            "champ: mounted {} at {}",
                            live_target.display_uri,
                            mount_dir.display()
                        );
                    }
                    live_target.mount_point = Some(mount_dir);
                }
                Err(mount_err) => {
                    if require_mount {
                        close_control_master(&live_target, ctrl);
                        let _ = std::fs::remove_file(ctrl);
                        return Err(format!("failed to mount remote workspace: {mount_err}"));
                    }
                    eprintln!(
                        "champ: warning: sshfs mount failed ({mount_err}); using SSH transport fallback"
                    );
                }
            }
        } else if require_mount {
            return Err(
                "SSH ControlMaster socket was not established; cannot mount remote workspace"
                    .into(),
            );
        }
    } else if require_mount {
        if let Some(ref ctrl) = live_target.control_path {
            close_control_master(&live_target, ctrl);
            let _ = std::fs::remove_file(ctrl);
        }
        return Err(format_dependency_error_message(
            &format_missing_tool_remediation("sshfs"),
        ));
    } else if interactive {
        eprintln!(
            "champ: connected to {} (SSH transport; install sshfs to mount locally)",
            live_target.display_uri
        );
    }

    let metrics = SshTransportMetrics {
        target: live_target.clone(),
        openssh_version: version_banner,
        latency_ms,
        remote_branch,
        connected: true,
        last_error: None,
    };

    Ok(SshWorkspaceSession {
        target: live_target,
        metrics,
        closed: false,
    })
}

pub fn probe_ssh_connection(target: &SshTarget) -> Result<SshTransportMetrics, DependencyError> {
    let version_banner = check_local_openssh()?;

    let start = Instant::now();
    let remote_probe = format!(
        "{} && pwd && (git rev-parse --abbrev-ref HEAD 2>/dev/null || true)",
        shell_cd_remote_path(&target.remote_path)
    );
    let mut args = ssh_base_args(target);
    args.push(remote_probe);

    let mut cmd = Command::new("ssh");
    cmd.args(&args);
    configure_safe_ssh_env(&mut cmd);
    let output = cmd.output();
    let latency_ms = start.elapsed().as_millis() as u64;

    match output {
        Ok(out) if out.status.success() => {
            let stdout = String::from_utf8_lossy(&out.stdout);
            let mut lines = stdout.lines().map(str::trim).filter(|l| !l.is_empty());
            let _pwd = lines.next();
            let branch = lines.next().filter(|b| !b.is_empty()).map(str::to_string);
            Ok(SshTransportMetrics {
                target: target.clone(),
                openssh_version: version_banner,
                latency_ms,
                remote_branch: branch,
                connected: true,
                last_error: None,
            })
        }
        Ok(out) => {
            let stderr = String::from_utf8_lossy(&out.stderr);
            Ok(SshTransportMetrics {
                target: target.clone(),
                openssh_version: version_banner,
                latency_ms,
                remote_branch: None,
                connected: false,
                last_error: Some(format_ssh_failure(target, &stderr)),
            })
        }
        Err(e) => Ok(SshTransportMetrics {
            target: target.clone(),
            openssh_version: version_banner,
            latency_ms,
            remote_branch: None,
            connected: false,
            last_error: Some(format_spawn_error("ssh", &e)),
        }),
    }
}

fn remote_cmd_timeout() -> Duration {
    let secs = std::env::var("CHAMP_SHELL_TIMEOUT_SECS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .filter(|&s| s > 0)
        .unwrap_or(DEFAULT_REMOTE_CMD_TIMEOUT_SECS);
    Duration::from_secs(secs)
}

/// Read up to `limit` bytes from `reader`, then continue draining any remaining bytes
/// so the child process never blocks on a full pipe. Returns `(captured, total_bytes, truncated)`.
fn read_bounded_stream<R: Read>(mut reader: R, limit: usize) -> (Vec<u8>, usize, bool) {
    let mut captured = Vec::new();
    let mut total = 0usize;
    let mut truncated = false;
    let mut buf = [0u8; 8192];
    loop {
        match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                total = total.saturating_add(n);
                if captured.len() < limit {
                    let take = (limit - captured.len()).min(n);
                    captured.extend_from_slice(&buf[..take]);
                    if take < n {
                        truncated = true;
                    }
                } else {
                    truncated = true;
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
    (captured, total, truncated)
}

/// Execute a shell command on the remote host with timeout enforcement, bounded output capture,
/// and structured exit-code reporting (distinguishing SSH transport failure exit 255 from
/// normal non-zero command exits like `grep` exit 1 or `systemctl is-active` exit 3).
pub fn exec_remote_command(target: &SshTarget, command: &str) -> Result<String, String> {
    let remote_cmd = format!(
        "{} && {{ {}; }}",
        shell_cd_remote_path(&target.remote_path),
        command
    );
    let mut args = ssh_base_args(target);
    args.push(remote_cmd);
    let mut cmd = Command::new("ssh");
    cmd.args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    configure_safe_ssh_env(&mut cmd);

    let mut child = cmd.spawn().map_err(|e| format_spawn_error("ssh", &e))?;
    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();

    let out_handle = std::thread::spawn(move || {
        stdout_pipe
            .map(|r| read_bounded_stream(r, MAX_REMOTE_OUTPUT_BYTES))
            .unwrap_or_else(|| (Vec::new(), 0, false))
    });
    let err_handle = std::thread::spawn(move || {
        stderr_pipe
            .map(|r| read_bounded_stream(r, MAX_REMOTE_OUTPUT_BYTES))
            .unwrap_or_else(|| (Vec::new(), 0, false))
    });

    let timeout = remote_cmd_timeout();
    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = out_handle.join();
                    let _ = err_handle.join();
                    return Err(format!(
                        "SSH command timed out after {}s on {}",
                        timeout.as_secs(),
                        target.display_uri
                    ));
                }
                std::thread::sleep(Duration::from_millis(15));
            }
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = out_handle.join();
                let _ = err_handle.join();
                return Err(format!("SSH command wait failed: {e}"));
            }
        }
    };

    let (stdout_bytes, stdout_total, stdout_trunc) =
        out_handle.join().unwrap_or_else(|_| (Vec::new(), 0, false));
    let (stderr_bytes, stderr_total, stderr_trunc) =
        err_handle.join().unwrap_or_else(|_| (Vec::new(), 0, false));

    let mut stdout = String::from_utf8_lossy(&stdout_bytes).to_string();
    if stdout_trunc {
        stdout.push_str(&format!(
            "\n... [stdout truncated at {} KiB; total {} bytes]",
            MAX_REMOTE_OUTPUT_BYTES / 1024,
            stdout_total
        ));
    }
    let mut stderr = String::from_utf8_lossy(&stderr_bytes).to_string();
    if stderr_trunc {
        stderr.push_str(&format!(
            "\n... [stderr truncated at {} KiB; total {} bytes]",
            MAX_REMOTE_OUTPUT_BYTES / 1024,
            stderr_total
        ));
    }

    let combined = if stderr.trim().is_empty() {
        stdout.clone()
    } else if stdout.trim().is_empty() {
        stderr.clone()
    } else {
        format!("{stdout}\n{stderr}")
    };

    if status.success() {
        return Ok(combined);
    }

    let code = status.code().unwrap_or(-1);
    // OpenSSH reserves exit code 255 for SSH transport/connection/auth failures.
    if code == 255 {
        return Err(format_ssh_failure(
            target,
            if stderr.trim().is_empty() {
                &stdout
            } else {
                &stderr
            },
        ));
    }

    if combined.trim().is_empty() {
        Ok(format!("[exit code {code}]"))
    } else {
        Ok(format!("[exit code {code}]\n{combined}"))
    }
}

pub fn read_remote_file(target: &SshTarget, path: &str) -> Result<String, String> {
    read_remote_file_range(target, path, None, None)
}

pub fn read_remote_file_range(
    target: &SshTarget,
    path: &str,
    start_line: Option<usize>,
    end_line: Option<usize>,
) -> Result<String, String> {
    let safe_path = validate_remote_read_path(path)?;
    let quoted = shell_quote_remote_path(&safe_path);
    let cmd = match (start_line, end_line) {
        (Some(s), Some(e)) => {
            let start = s.max(1);
            let end = e.max(start);
            format!("sed -n '{start},{end}p' -- {quoted}")
        }
        (Some(s), None) => {
            let start = s.max(1);
            format!("sed -n '{start},$p' -- {quoted}")
        }
        (None, Some(e)) => {
            let end = e.max(1);
            format!("sed -n '1,{end}p' -- {quoted}")
        }
        (None, None) => format!("head -c {} -- {quoted}", MAX_REMOTE_OUTPUT_BYTES + 1),
    };
    exec_remote_command(target, &cmd)
}

pub fn write_remote_file(
    target: &SshTarget,
    rel_path: &str,
    content: &str,
) -> Result<String, String> {
    let safe_rel = validate_remote_rel_path(rel_path)?;
    let quoted = shell_quote_remote_path(&safe_rel);
    let remote_cmd = format!(
        "{} && mkdir -p \"$(dirname -- {quoted})\" && cat > {quoted}",
        shell_cd_remote_path(&target.remote_path)
    );
    let mut args = ssh_base_args(target);
    args.push(remote_cmd);
    let mut cmd = Command::new("ssh");
    cmd.args(&args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    configure_safe_ssh_env(&mut cmd);
    let mut child = cmd.spawn().map_err(|e| format_spawn_error("ssh", &e))?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(content.as_bytes())
            .map_err(|e| format!("failed to write remote file stdin: {e}"))?;
    }
    let out = child
        .wait_with_output()
        .map_err(|e| format!("ssh remote write failed: {e}"))?;
    if out.status.success() {
        Ok(format!(
            "Wrote {} ({} bytes) on {}",
            safe_rel,
            content.len(),
            target.display_uri
        ))
    } else {
        Err(format_ssh_failure(
            target,
            &String::from_utf8_lossy(&out.stderr),
        ))
    }
}

pub fn list_remote_dir(target: &SshTarget, rel_path: &str) -> Result<String, String> {
    let safe_rel = validate_remote_read_path(rel_path)?;
    exec_remote_command(
        target,
        &format!("ls -la -- {}", shell_quote_remote_path(&safe_rel)),
    )
}

pub fn remote_git_status(target: &SshTarget) -> Result<String, String> {
    exec_remote_command(target, "git status --short --branch")
}

pub fn remote_git_diff(target: &SshTarget, rel_path: Option<&str>) -> Result<String, String> {
    let cmd = match rel_path.filter(|s| !s.trim().is_empty()) {
        Some(p) => {
            let safe = validate_remote_read_path(p)?;
            format!("git diff -- {}", shell_quote_remote_path(&safe))
        }
        None => "git diff".to_string(),
    };
    exec_remote_command(target, &cmd)
}

pub fn remote_grep(
    target: &SshTarget,
    pattern: &str,
    rel_path: Option<&str>,
) -> Result<String, String> {
    let scope = match rel_path.filter(|s| !s.trim().is_empty()) {
        Some(p) => validate_remote_read_path(p)?,
        None => ".".to_string(),
    };
    let q_pat = shell_quote_remote_path(pattern);
    let q_scope = shell_quote_remote_path(&scope);
    exec_remote_command(
        target,
        &format!(
            "(command -v rg >/dev/null 2>&1 && rg -n --no-heading -- {q_pat} {q_scope} || grep -rn -- {q_pat} {q_scope}) | head -n 100"
        ),
    )
}

pub fn remote_edit_file(
    target: &SshTarget,
    rel_path: &str,
    old_string: &str,
    new_string: &str,
) -> Result<String, String> {
    if old_string.is_empty() {
        return Err("old_string must not be empty".into());
    }
    let current = read_remote_file(target, rel_path)?;
    let matches = current.matches(old_string).count();
    if matches == 0 {
        return Err(format!("old_string not found in {rel_path}"));
    }
    if matches > 1 {
        return Err(format!(
            "old_string matched {matches} times in {rel_path}; provide more surrounding context"
        ));
    }
    let updated = current.replacen(old_string, new_string, 1);
    write_remote_file(target, rel_path, &updated)?;
    Ok(format!("Edited {rel_path} on {}", target.display_uri))
}

pub fn remote_delete_file(target: &SshTarget, rel_path: &str) -> Result<String, String> {
    let safe_rel = validate_remote_rel_path(rel_path)?;
    exec_remote_command(
        target,
        &format!("rm -- {}", shell_quote_remote_path(&safe_rel)),
    )?;
    Ok(format!("Deleted {safe_rel} on {}", target.display_uri))
}

pub fn remote_file_search(
    target: &SshTarget,
    pattern: &str,
    rel_path: Option<&str>,
) -> Result<String, String> {
    let scope = match rel_path.filter(|s| !s.trim().is_empty()) {
        Some(p) => validate_remote_read_path(p)?,
        None => ".".to_string(),
    };
    let q_scope = shell_quote_remote_path(&scope);
    let q_pat = shell_quote_remote_path(pattern);
    exec_remote_command(
        target,
        &format!(
            "find {q_scope} \\( -name .git -o -name node_modules -o -name .terraform -o -name .terragrunt-cache -o -name target \\) -prune -o -type f -name {q_pat} -print | head -n 200"
        ),
    )
}

pub fn remote_repo_inventory(target: &SshTarget, rel_path: Option<&str>) -> Result<String, String> {
    let scope = match rel_path.filter(|s| !s.trim().is_empty()) {
        Some(p) => validate_remote_read_path(p)?,
        None => ".".to_string(),
    };
    let q_scope = shell_quote_remote_path(&scope);
    exec_remote_command(
        target,
        &format!(
            "find {q_scope} \\( -name .git -o -name node_modules -o -name .terraform -o -name .terragrunt-cache -o -name target -o -name .venv \\) -prune -o -type f -print | sort | head -n 300"
        ),
    )
}

pub fn remote_git_log(target: &SshTarget, limit: usize) -> Result<String, String> {
    let n = limit.clamp(1, 50);
    exec_remote_command(target, &format!("git log -n {n} --oneline"))
}

/// Dispatch built-in agent tools against an SSH remote workspace when not mounted via `sshfs`.
pub fn execute_remote_tool(target: &SshTarget, name: &str, args: &Value) -> Result<String, String> {
    match name {
        "run_terminal_cmd" => {
            let cmd = args
                .get("command")
                .and_then(|v| v.as_str())
                .ok_or_else(|| "missing 'command' argument".to_string())?;
            exec_remote_command(target, cmd)
        }
        "read_file" => {
            let path = args
                .get("path")
                .and_then(|v| v.as_str())
                .ok_or_else(|| "missing 'path' argument".to_string())?;
            let start_line = args
                .get("start_line")
                .or_else(|| args.get("startLine"))
                .or_else(|| args.get("offset"))
                .and_then(|v| v.as_u64())
                .map(|n| n as usize);
            let end_line = args
                .get("end_line")
                .or_else(|| args.get("endLine"))
                .and_then(|v| v.as_u64())
                .map(|n| n as usize)
                .or_else(|| {
                    args.get("limit")
                        .and_then(|v| v.as_u64())
                        .map(|lim| start_line.unwrap_or(1).saturating_add(lim as usize).saturating_sub(1))
                });
            read_remote_file_range(target, path, start_line, end_line)
        }
        "read_files" => {
            let paths = args
                .get("paths")
                .and_then(|v| v.as_array())
                .ok_or_else(|| "missing 'paths' array argument".to_string())?;
            let mut out = String::new();
            for p in paths.iter().take(10) {
                let Some(rel) = p.as_str() else { continue };
                out.push_str(&format!("=== {rel} ===\n"));
                match read_remote_file(target, rel) {
                    Ok(content) => {
                        out.push_str(&content);
                        if !content.ends_with('\n') {
                            out.push('\n');
                        }
                    }
                    Err(e) => out.push_str(&format!("[error: {e}]\n")),
                }
            }
            Ok(out)
        }
        "write_file" | "create_file" => {
            let path = args
                .get("path")
                .and_then(|v| v.as_str())
                .ok_or_else(|| "missing 'path' argument".to_string())?;
            let content = args
                .get("content")
                .and_then(|v| v.as_str())
                .ok_or_else(|| "missing 'content' argument".to_string())?;
            write_remote_file(target, path, content)
        }
        "edit_file" => {
            let path = args
                .get("path")
                .and_then(|v| v.as_str())
                .ok_or_else(|| "missing 'path' argument".to_string())?;
            let old_str = args
                .get("old_string")
                .and_then(|v| v.as_str())
                .ok_or_else(|| "missing 'old_string' argument".to_string())?;
            let new_str = args
                .get("new_string")
                .and_then(|v| v.as_str())
                .ok_or_else(|| "missing 'new_string' argument".to_string())?;
            remote_edit_file(target, path, old_str, new_str)
        }
        "delete_file" => {
            let path = args
                .get("path")
                .and_then(|v| v.as_str())
                .ok_or_else(|| "missing 'path' argument".to_string())?;
            remote_delete_file(target, path)
        }
        "list_directory" => {
            let path = args.get("path").and_then(|v| v.as_str()).unwrap_or(".");
            list_remote_dir(target, path)
        }
        "file_search" => {
            let pattern = args
                .get("pattern")
                .or_else(|| args.get("query"))
                .and_then(|v| v.as_str())
                .unwrap_or("*");
            let path = args.get("path").and_then(|v| v.as_str());
            remote_file_search(target, pattern, path)
        }
        "repo_inventory" => {
            let path = args.get("path").and_then(|v| v.as_str());
            remote_repo_inventory(target, path)
        }
        "git_status" => remote_git_status(target),
        "git_diff" => {
            let path = args.get("path").and_then(|v| v.as_str());
            remote_git_diff(target, path)
        }
        "git_log" => {
            let limit = args.get("limit").and_then(|v| v.as_u64()).unwrap_or(10) as usize;
            remote_git_log(target, limit)
        }
        "grep_search" => {
            let pattern = args
                .get("pattern")
                .or_else(|| args.get("query"))
                .and_then(|v| v.as_str())
                .ok_or_else(|| "missing 'pattern' argument".to_string())?;
            let path = args.get("path").and_then(|v| v.as_str());
            remote_grep(target, pattern, path)
        }
        other => Err(format!(
            "tool '{other}' is not supported over SSH remote workspaces without an sshfs mount ({}); install sshfs to mount locally or use run_terminal_cmd/read_file/read_files/edit_file/write_file/delete_file/list_directory/file_search/grep_search/repo_inventory/git_status/git_diff/git_log",
            target.display_uri
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_valid_ssh_uris_aliases_and_scp() {
        let t = parse_ssh_workspace_spec("ssh://ops@prod-01:2222/etc/nginx").unwrap();
        assert_eq!(t.user, "ops");
        assert_eq!(t.host, "prod-01");
        assert_eq!(t.port, Some(2222));
        assert_eq!(t.remote_path, "/etc/nginx");
        assert_eq!(t.display_uri, "ssh://ops@prod-01:2222/etc/nginx");
        assert_eq!(t.ssh_destination(), "ops@prod-01");

        let t2 = parse_ssh_workspace_spec("ssh://dev@host/app").unwrap();
        assert_eq!(t2.remote_path, "/app");
        assert_eq!(t2.port, None);

        let t3 = parse_ssh_workspace_spec("ssh://dev@host").unwrap();
        assert_eq!(t3.remote_path, "~");
        assert_eq!(shell_cd_remote_path(&t3.remote_path), "cd ~");

        let t4 = parse_ssh_workspace_spec("ssh://dev@host/~/proj").unwrap();
        assert_eq!(t4.remote_path, "~/proj");
        assert_eq!(shell_cd_remote_path(&t4.remote_path), "cd ~/'proj'");

        // ~/.ssh/config host alias without user@
        let alias = parse_ssh_workspace_spec("ssh://prod-alias/srv/app").unwrap();
        assert_eq!(alias.user, "");
        assert_eq!(alias.host, "prod-alias");
        assert_eq!(alias.remote_path, "/srv/app");
        assert_eq!(alias.ssh_destination(), "prod-alias");
        assert_eq!(alias.display_uri, "ssh://prod-alias/srv/app");

        // SCP-style user@host:/path and user@host:~/rel
        let scp1 = parse_ssh_workspace_spec("ops@prod-01:/etc/nginx").unwrap();
        assert_eq!(scp1.user, "ops");
        assert_eq!(scp1.host, "prod-01");
        assert_eq!(scp1.remote_path, "/etc/nginx");
        assert_eq!(scp1.display_uri, "ssh://ops@prod-01/etc/nginx");

        let scp2 = parse_ssh_workspace_spec("ops@prod-01:infra/tf").unwrap();
        assert_eq!(scp2.remote_path, "~/infra/tf");
    }

    #[test]
    fn ssh_base_args_uses_control_master_socket_when_present() {
        let mut t = parse_ssh_workspace_spec("ssh://ops@prod-01:2222/etc/nginx").unwrap();
        t.control_path = Some(PathBuf::from("/tmp/champ-test.sock"));
        let args = ssh_base_args(&t);
        assert!(args.windows(2).any(|w| w == ["-S", "/tmp/champ-test.sock"]));
        assert!(args.windows(2).any(|w| w == ["-o", "ControlMaster=no"]));
        assert_eq!(args.last().map(String::as_str), Some("ops@prod-01"));
    }

    #[test]
    fn sshfs_remote_spec_formats_home_and_abs_paths() {
        let home = parse_ssh_workspace_spec("ssh://ops@prod-01").unwrap();
        assert_eq!(format_sshfs_remote_spec(&home), "ops@prod-01:");

        let rel = parse_ssh_workspace_spec("ssh://ops@prod-01/~/repo").unwrap();
        assert_eq!(format_sshfs_remote_spec(&rel), "ops@prod-01:repo");

        let abs = parse_ssh_workspace_spec("ssh://prod-alias/srv/app").unwrap();
        assert_eq!(format_sshfs_remote_spec(&abs), "prod-alias:/srv/app");
    }

    #[test]
    fn parse_rejects_injection_and_malformed() {
        assert!(parse_ssh_workspace_spec("http://x").is_err());
        assert!(parse_ssh_workspace_spec("ssh://-oProxyCommand@host").is_err());
        assert!(parse_ssh_workspace_spec("ssh://user@-oProxyCommand").is_err());
        assert!(parse_ssh_workspace_spec("ssh://user@ host").is_err());
        assert!(parse_ssh_workspace_spec("ssh://user@host:99999").is_err());
        assert!(validate_remote_rel_path("../etc/passwd").is_err());
        assert!(validate_remote_rel_path("/etc/passwd").is_err());
        assert_eq!(
            validate_remote_rel_path("src/main.rs").unwrap(),
            "src/main.rs"
        );
    }

    #[test]
    fn parse_preserves_explicit_root_slash() {
        let root = parse_ssh_workspace_spec("ssh://ops@prod-01/").unwrap();
        assert_eq!(root.remote_path, "/");
        assert_eq!(root.display_uri, "ssh://ops@prod-01/");
        assert_eq!(shell_cd_remote_path(&root.remote_path), "cd '/'");

        let home = parse_ssh_workspace_spec("ssh://ops@prod-01").unwrap();
        assert_eq!(home.remote_path, "~");
        assert_eq!(home.display_uri, "ssh://ops@prod-01");
    }

    #[test]
    fn read_path_allows_abs_system_paths_but_blocks_traversal() {
        assert_eq!(
            validate_remote_read_path("/var/log/nginx/error.log").unwrap(),
            "/var/log/nginx/error.log"
        );
        assert_eq!(
            validate_remote_read_path("src/main.rs").unwrap(),
            "src/main.rs"
        );
        assert!(validate_remote_read_path("/var/log/../etc/shadow").is_err());
        assert!(validate_remote_read_path("-rf").is_err());
        assert!(validate_remote_read_path("~/secret").is_err());
    }

    #[test]
    fn safe_read_only_diagnostic_cmd_allowlist() {
        assert!(is_safe_read_only_diagnostic_cmd("df -h"));
        assert!(is_safe_read_only_diagnostic_cmd("systemctl status nginx"));
        assert!(is_safe_read_only_diagnostic_cmd(
            "journalctl -u nginx -n 50 | grep -i error"
        ));
        assert!(is_safe_read_only_diagnostic_cmd(
            "ps aux | grep nginx | head -n 20"
        ));
        assert!(is_safe_read_only_diagnostic_cmd(
            "docker logs --tail 100 web"
        ));
        assert!(!is_safe_read_only_diagnostic_cmd("tail -f /var/log/syslog"));
        assert!(!is_safe_read_only_diagnostic_cmd("journalctl -f"));
        assert!(!is_safe_read_only_diagnostic_cmd("systemctl restart nginx"));
        assert!(!is_safe_read_only_diagnostic_cmd("rm -rf /tmp/foo"));
        assert!(!is_safe_read_only_diagnostic_cmd("df -h > /tmp/out"));
        assert!(!is_safe_read_only_diagnostic_cmd("df -h; rm -rf /"));
        assert!(!is_safe_read_only_diagnostic_cmd("cat $(whoami)"));
    }

    #[test]
    fn bounded_stream_caps_and_drains() {
        let data = [b'a'; 100];
        let (cap, total, trunc) = read_bounded_stream(&data[..], 32);
        assert_eq!(cap.len(), 32);
        assert_eq!(total, 100);
        assert!(trunc);
    }
}
