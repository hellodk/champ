//! SSH remote workspace parsing, preflight probes, remote tool execution, and structured dependency remediation.

use std::io::Write;
use std::process::{Command, Stdio};
use std::time::Instant;

use serde_json::Value;

use crate::doctor_cmd::{check_openssh_meets_min, parse_openssh_version};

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
    let auth = format!("{user}@{host}");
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

/// Parse and strictly validate `ssh://user@host[:port][/path]`.
pub fn parse_ssh_workspace_spec(raw: &str) -> Result<SshTarget, String> {
    let trimmed = raw.trim();
    let rest = trimmed
        .strip_prefix("ssh://")
        .ok_or_else(|| "workspace must use ssh:// scheme".to_string())?;

    if rest.is_empty() {
        return Err("ssh:// target is empty".into());
    }

    let (auth, path_part) = match rest.find('/') {
        Some(idx) => (&rest[..idx], Some(&rest[idx + 1..])),
        None => (rest, None),
    };

    let (user, host_port) = auth
        .split_once('@')
        .ok_or_else(|| "ssh:// requires user@host".to_string())?;
    if user.is_empty() || has_injection_chars(user) {
        return Err("invalid ssh user".into());
    }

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
        None | Some("") => "~".to_string(),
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

    let display_uri = canonical_display_uri(user, &host, port, &remote_path);
    Ok(SshTarget {
        user: user.to_string(),
        host,
        port,
        remote_path,
        display_uri,
    })
}

/// Ensure a tool-supplied relative path stays within the remote workspace root.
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
        "ConnectTimeout=8".into(),
    ];
    if let Some(p) = target.port {
        args.push("-p".into());
        args.push(p.to_string());
    }
    args.push("--".into());
    args.push(format!("{}@{}", target.user, target.host));
    args
}

fn format_ssh_failure(target: &SshTarget, stderr: &str) -> String {
    let trimmed = stderr.trim();
    if trimmed.to_ascii_lowercase().contains("permission denied") {
        format!(
            "{trimmed}\nFix: configure SSH key auth (`ssh-copy-id {}@{}`) or load your key with `ssh-add`.",
            target.user, target.host
        )
    } else if trimmed.is_empty() {
        format!("SSH command failed against {}", target.display_uri)
    } else {
        trimmed.to_string()
    }
}

pub fn probe_ssh_connection(target: &SshTarget) -> Result<SshTransportMetrics, DependencyError> {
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

pub fn exec_remote_command(target: &SshTarget, command: &str) -> Result<String, String> {
    let remote_cmd = format!("{} && {}", shell_cd_remote_path(&target.remote_path), command);
    let mut args = ssh_base_args(target);
    args.push(remote_cmd);
    let mut cmd = Command::new("ssh");
    cmd.args(&args);
    configure_safe_ssh_env(&mut cmd);
    let out = cmd.output().map_err(|e| format_spawn_error("ssh", &e))?;
    let stdout = String::from_utf8_lossy(&out.stdout).to_string();
    let stderr = String::from_utf8_lossy(&out.stderr).to_string();
    if out.status.success() {
        if stderr.trim().is_empty() {
            Ok(stdout)
        } else if stdout.trim().is_empty() {
            Ok(stderr)
        } else {
            Ok(format!("{stdout}\n{stderr}"))
        }
    } else {
        Err(format_ssh_failure(target, if stderr.trim().is_empty() { &stdout } else { &stderr }))
    }
}

pub fn read_remote_file(target: &SshTarget, rel_path: &str) -> Result<String, String> {
    let safe_rel = validate_remote_rel_path(rel_path)?;
    exec_remote_command(target, &format!("cat -- {}", shell_quote_remote_path(&safe_rel)))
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
        Ok(format!("Wrote {} ({} bytes) on {}", safe_rel, content.len(), target.display_uri))
    } else {
        Err(format_ssh_failure(target, &String::from_utf8_lossy(&out.stderr)))
    }
}

pub fn list_remote_dir(target: &SshTarget, rel_path: &str) -> Result<String, String> {
    let safe_rel = validate_remote_rel_path(rel_path)?;
    exec_remote_command(target, &format!("ls -la -- {}", shell_quote_remote_path(&safe_rel)))
}

pub fn remote_git_status(target: &SshTarget) -> Result<String, String> {
    exec_remote_command(target, "git status --short --branch")
}

pub fn remote_git_diff(target: &SshTarget, rel_path: Option<&str>) -> Result<String, String> {
    let cmd = match rel_path.filter(|s| !s.trim().is_empty()) {
        Some(p) => {
            let safe = validate_remote_rel_path(p)?;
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
        Some(p) => validate_remote_rel_path(p)?,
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

/// Dispatch built-in agent tools against an SSH remote workspace, failing closed on host-only tools.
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
            read_remote_file(target, path)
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
        "list_directory" => {
            let path = args.get("path").and_then(|v| v.as_str()).unwrap_or(".");
            list_remote_dir(target, path)
        }
        "git_status" => remote_git_status(target),
        "git_diff" => {
            let path = args.get("path").and_then(|v| v.as_str());
            remote_git_diff(target, path)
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
            "tool '{other}' is not supported over SSH remote workspaces ({}); use run_terminal_cmd, read_file, write_file, list_directory, grep_search, git_status, or git_diff",
            target.display_uri
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_valid_ssh_uris() {
        let t = parse_ssh_workspace_spec("ssh://ops@prod-01:2222/etc/nginx").unwrap();
        assert_eq!(t.user, "ops");
        assert_eq!(t.host, "prod-01");
        assert_eq!(t.port, Some(2222));
        assert_eq!(t.remote_path, "/etc/nginx");
        assert_eq!(t.display_uri, "ssh://ops@prod-01:2222/etc/nginx");

        let t2 = parse_ssh_workspace_spec("ssh://dev@host/app").unwrap();
        assert_eq!(t2.remote_path, "/app");
        assert_eq!(t2.port, None);

        let t3 = parse_ssh_workspace_spec("ssh://dev@host").unwrap();
        assert_eq!(t3.remote_path, "~");
        assert_eq!(shell_cd_remote_path(&t3.remote_path), "cd ~");

        let t4 = parse_ssh_workspace_spec("ssh://dev@host/~/proj").unwrap();
        assert_eq!(t4.remote_path, "~/proj");
        assert_eq!(shell_cd_remote_path(&t4.remote_path), "cd ~/'proj'");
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
        assert_eq!(validate_remote_rel_path("src/main.rs").unwrap(), "src/main.rs");
    }
}
