use regex::Regex;

pub struct SandboxCheck {
    pub allowed: bool,
    pub reason: Option<String>,
}

pub fn check_command(cmd: &str) -> SandboxCheck {
    let trimmed = cmd.trim();
    if trimmed.is_empty() {
        return SandboxCheck {
            allowed: false,
            reason: Some("empty command".into()),
        };
    }
    let patterns: &[(&str, &str)] = &[
        (r"(?i)\bsudo\b|\bdoas\b|\bpkexec\b|\bsu\s+", "privilege escalation blocked"),
        (r"(?i)\brm\s+.*(-rf|-fr|--recursive).*(/\s|/\*|\~|\$HOME|\.\s*$)", "destructive rm blocked"),
        (r"(?i)\bmkfs\b|\bdd\s+.*of=/dev/", "disk format/dd blocked"),
        (
            r"(?i)(curl|wget)[^|]*\|\s*(bash|sh|zsh|python)",
            "pipe-to-shell blocked",
        ),
    ];
    for (pat, reason) in patterns {
        if Regex::new(pat).map(|re| re.is_match(trimmed)).unwrap_or(false) {
            return SandboxCheck {
                allowed: false,
                reason: Some((*reason).into()),
            };
        }
    }
    SandboxCheck {
        allowed: true,
        reason: None,
    }
}