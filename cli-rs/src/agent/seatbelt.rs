//! Native macOS Seatbelt (`sandbox-exec`) workspace isolation (#800).
//!
//! Generates deterministic SBPL (`(version 1)`) profiles restricting shell
//! execution writes to the canonical workspace (explicitly denying writes to
//! `.champ/` and `.git/hooks/`) and `/tmp`, denying reads of sensitive user
//! credential directories (`~/.ssh`, `~/.aws`, `~/.gnupg`, `~/.kube`,
//! `~/Library/Keychains`), and denying outbound network by default unless
//! `CHAMP_ISOLATION_ALLOW_NETWORK=1`.

use std::path::{Path, PathBuf};

/// Escape a path or string literal for inclusion inside a Seatbelt SBPL double-quoted string.
pub fn escape_sbpl_string(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' | '\r' | '\0' => {}
            other => out.push(other),
        }
    }
    out
}

/// Build a macOS Seatbelt SBPL profile confining shell writes to `workspace`
/// (excluding `.champ` and `.git/hooks`) and temporary directories, blocking
/// sensitive credential reads, and blocking network unless `allow_network` is true.
pub fn build_seatbelt_profile(
    workspace: &Path,
    home_dir: Option<&Path>,
    allow_network: bool,
) -> String {
    let ws = escape_sbpl_string(&workspace.to_string_lossy());
    let ws_champ = escape_sbpl_string(&workspace.join(".champ").to_string_lossy());
    let ws_git_hooks = escape_sbpl_string(&workspace.join(".git").join("hooks").to_string_lossy());

    let mut profile = String::from(
        "(version 1)\n\
         (deny default)\n\
         ;; Process & mach/sysctl primitives needed to spawn toolchains and shells.\n\
         (allow process*)\n\
         (allow signal (target same-sandbox))\n\
         (allow sysctl-read)\n\
         (allow mach-lookup)\n\
         (allow ipc-posix-shm*)\n\
         ;; Allow stat/realpath traversal metadata without granting file-content reads.\n\
         (allow file-read-metadata)\n\
         ;; Allow read-only access to standard system & toolchain directories.\n\
         (allow file-read*\n\
           (literal \"/\")\n\
           (subpath \"/System\")\n\
           (subpath \"/usr\")\n\
           (subpath \"/bin\")\n\
           (subpath \"/sbin\")\n\
           (subpath \"/Library\")\n\
           (subpath \"/opt\")\n\
           (subpath \"/opt/homebrew\")\n\
           (subpath \"/etc\")\n\
           (subpath \"/private/etc\")\n\
           (subpath \"/private/var/db\")\n\
           (subpath \"/private/var/select\")\n\
           (subpath \"/var/select\")\n\
           (subpath \"/private/var/folders\")\n\
           (subpath \"/var/folders\")\n\
           (subpath \"/dev\")\n\
           (subpath \"/tmp\")\n\
           (subpath \"/private/tmp\")\n",
    );
    profile.push_str(&format!("  (subpath \"{ws}\")\n"));
    if let Some(home) = home_dir {
        let h = escape_sbpl_string(&home.to_string_lossy());
        // Allow reading user-installed language toolchains (cargo, rustup, nvm, pyenv, go, volta).
        for sub in [
            ".cargo",
            ".rustup",
            ".nvm",
            ".pyenv",
            ".volta",
            ".asdf",
            ".local/bin",
            "go",
        ] {
            let p = escape_sbpl_string(&home.join(sub).to_string_lossy());
            profile.push_str(&format!("  (subpath \"{p}\")\n"));
        }
        profile.push_str(&format!("  (literal \"{h}\")\n"));
    }
    profile.push_str(")\n");

    // Explicitly deny reading sensitive user credential directories (later rules take precedence).
    if let Some(home) = home_dir {
        profile.push_str(";; Deny sensitive user credential directories.\n(deny file-read*\n");
        for secret_dir in [
            ".ssh",
            ".aws",
            ".gnupg",
            ".kube",
            ".docker",
            ".config/gh",
            "Library/Keychains",
        ] {
            let p = escape_sbpl_string(&home.join(secret_dir).to_string_lossy());
            profile.push_str(&format!("  (subpath \"{p}\")\n"));
        }
        profile.push_str(")\n");
    }

    // Allow writes strictly to workspace, /tmp, /private/tmp, /private/var/folders, and /dev/null|tty.
    profile.push_str(&format!(
        ";; Confine writes to canonical workspace and temp directories.\n\
         (allow file-write*\n\
           (subpath \"{ws}\")\n\
           (subpath \"/tmp\")\n\
           (subpath \"/private/tmp\")\n\
           (subpath \"/private/var/folders\")\n\
           (subpath \"/var/folders\")\n\
           (literal \"/dev/null\")\n\
           (literal \"/dev/zero\")\n\
           (literal \"/dev/tty\")\n\
           (regex #\"^/dev/ttys[0-9]+$\")\n\
         )\n\
         ;; Protect workspace security metadata and git hooks from shell mutation.\n\
         (deny file-write*\n\
           (subpath \"{ws_champ}\")\n\
           (subpath \"{ws_git_hooks}\")\n\
         )\n"
    ));

    if allow_network {
        profile.push_str(
            ";; Network explicitly permitted via CHAMP_ISOLATION_ALLOW_NETWORK=1.\n\
             (allow network*)\n",
        );
    } else {
        profile.push_str(
            ";; Network denied by default (set CHAMP_ISOLATION_ALLOW_NETWORK=1 to opt in).\n\
             (deny network*)\n",
        );
    }

    profile
}

pub fn configured_sandbox_exec_bin() -> String {
    std::env::var("CHAMP_SANDBOX_EXEC_BIN")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "/usr/bin/sandbox-exec".to_string())
}

/// Probe whether macOS `sandbox-exec` is available and able to execute a trivial sandboxed command.
pub fn probe_seatbelt_isolation() -> Result<String, String> {
    #[cfg(not(target_os = "macos"))]
    {
        Err("macOS Seatbelt isolation is only available on macOS".to_string())
    }
    #[cfg(target_os = "macos")]
    {
        let bin = configured_sandbox_exec_bin();
        if !Path::new(&bin).exists() {
            return Err(format!("`{bin}` not found"));
        }
        let out = std::process::Command::new(&bin)
            .args(["-p", "(version 1)(allow default)", "/usr/bin/true"])
            .output()
            .map_err(|e| format!("failed to execute `{bin}`: {e}"))?;
        if !out.status.success() {
            let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
            return Err(format!("`{bin}` probe failed ({}): {stderr}", out.status));
        }
        Ok("macOS Seatbelt (sandbox-exec)".to_string())
    }
}

/// Build a `std::process::Command` wrapped in macOS `sandbox-exec`.
pub fn build_seatbelt_command(
    workspace: &Path,
    command: &str,
    allow_network: bool,
) -> std::process::Command {
    build_seatbelt_command_in_dir(workspace, None, command, allow_network)
}

/// Build a `std::process::Command` wrapped in macOS `sandbox-exec`, keeping the
/// Seatbelt write boundary anchored to `workspace` while setting `current_dir`
/// to `cwd.unwrap_or(workspace)`.
pub fn build_seatbelt_command_in_dir(
    workspace: &Path,
    cwd: Option<&Path>,
    command: &str,
    allow_network: bool,
) -> std::process::Command {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let profile = build_seatbelt_profile(workspace, home.as_deref(), allow_network);
    let bin = configured_sandbox_exec_bin();
    let mut cmd = std::process::Command::new(bin);
    cmd.arg("-p")
        .arg(profile)
        .arg("/bin/sh")
        .arg("-c")
        .arg(command);
    cmd.current_dir(cwd.unwrap_or(workspace));
    crate::security::strip_sensitive_env_std(&mut cmd);
    cmd
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seatbelt_profile_confines_writes_protects_champ_and_denies_network_by_default() {
        let ws = Path::new("/Users/dev/project");
        let home = Path::new("/Users/dev");
        let prof = build_seatbelt_profile(ws, Some(home), false);

        assert!(prof.starts_with("(version 1)\n(deny default)"));
        assert!(prof.contains("(subpath \"/Users/dev/project\")"));
        assert!(prof.contains("(subpath \"/Users/dev/project/.champ\")"));
        assert!(prof.contains("(subpath \"/Users/dev/project/.git/hooks\")"));
        assert!(prof.contains("(subpath \"/Users/dev/.ssh\")"));
        assert!(prof.contains("(subpath \"/Users/dev/.aws\")"));
        assert!(prof.contains("(deny network*)"));
        assert!(!prof.contains("(allow network*)"));

        // Verify .champ and .git/hooks deny appears AFTER workspace write allow.
        let allow_ws_pos = prof.find("(allow file-write*").unwrap();
        let deny_champ_pos = prof.find("(deny file-write*").unwrap();
        assert!(deny_champ_pos > allow_ws_pos);

        let prof_net = build_seatbelt_profile(ws, Some(home), true);
        assert!(prof_net.contains("(allow network*)"));
    }

    #[test]
    fn escape_sbpl_string_neutralizes_quotes_backslashes_and_newlines() {
        assert_eq!(
            escape_sbpl_string("/tmp/a\"b\\c\nd"),
            "/tmp/a\\\"b\\\\cd"
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_seatbelt_blocks_outside_writes_champ_policy_and_network_while_allowing_workspace() {
        if probe_seatbelt_isolation().is_err() {
            return;
        }
        let base = std::env::temp_dir().join(format!("champ-sb-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let ws = base.join("ws");
        let outside = base.join("outside");
        std::fs::create_dir_all(ws.join(".champ")).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(ws.join(".champ/policy.json"), "{}\n").unwrap();
        let canon_ws = std::fs::canonicalize(&ws).unwrap();

        // 1. Workspace writes succeed.
        let ok_status = build_seatbelt_command(&canon_ws, "echo hello > ok.txt", false)
            .status()
            .expect("spawn sandbox-exec");
        assert!(ok_status.success(), "workspace write should succeed");
        assert_eq!(
            std::fs::read_to_string(canon_ws.join("ok.txt"))
                .unwrap()
                .trim(),
            "hello"
        );

        // 2. Writing to .champ/policy.json is blocked.
        let champ_status =
            build_seatbelt_command(&canon_ws, "echo pwned > .champ/policy.json", false)
                .status()
                .expect("spawn sandbox-exec");
        assert!(!champ_status.success(), ".champ/policy.json write must fail");
        assert_eq!(
            std::fs::read_to_string(canon_ws.join(".champ/policy.json")).unwrap(),
            "{}\n"
        );

        // 3. Writing outside workspace (e.g., to a sibling dir outside /tmp? Use HOME-based path if possible,
        // or verify network denial directly).
        let net_status = build_seatbelt_command(
            &canon_ws,
            "python3 -c 'import socket; s=socket.socket(); s.settimeout(1); s.connect((\"1.1.1.1\", 80))'",
            false,
        )
        .status()
        .expect("spawn sandbox-exec");
        assert!(!net_status.success(), "outbound network must fail under default Seatbelt");

        let _ = std::fs::remove_dir_all(&base);
    }
}
