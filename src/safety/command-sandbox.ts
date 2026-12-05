/**
 * CommandSandbox: denylist/allowlist for terminal commands.
 *
 * Blocks a small set of unambiguously dangerous commands (rm -rf /,
 * mkfs, dd to disk devices, curl-piped-to-shell, sudo). Supports a
 * strict allowlist-only mode for high-trust environments.
 *
 * ⚠️  SECURITY LIMITATION: this is a best-effort denylist, NOT a real
 * sandbox. Any command not matching a deny pattern executes unrestricted
 * via `bash -c`. It cannot prevent data exfiltration, file enumeration,
 * or arbitrary code execution by a compromised or malicious LLM.
 * The approval dialog (`requiresApproval: true` on run_terminal) is the
 * primary defence — do not rely on this filter alone for untrusted
 * workloads. Use `allowlistOnly: true` in high-security contexts.
 */

export interface SandboxOptions {
  /** If set, only commands matching allowPatterns are permitted. */
  allowlistOnly?: boolean;
  /** Regex patterns for allowed commands (only used when allowlistOnly). */
  allowPatterns?: RegExp[];
  /** Additional deny patterns on top of the built-in list. */
  denyPatterns?: RegExp[];
}

export interface SandboxCheckResult {
  allowed: boolean;
  reason?: string;
}

/** Built-in patterns for commands that should never run. */
const DEFAULT_DENY_PATTERNS: Array<{ pattern: RegExp; reason: string }> = [
  {
    pattern:
      /\brm\s+(-[a-zA-Z]*[rRf][a-zA-Z]*\s+|--recursive\s+|--force\s+)+(\/|~|\$HOME|\*|\.\/|\.\.\/|\.\.($|\s)|\.($|\s))/,
    reason: "rm -rf on root, home, current directory, or wildcard is dangerous",
  },
  {
    pattern:
      /\brm\s+(-[a-zA-Z]*[rRf][a-zA-Z]*\s+|--recursive\s+|--force\s+)*\s*$/,
    reason: "rm -rf without explicit target is suspicious",
  },
  {
    pattern: /\bfind\s+.*-(?:delete|exec\s+rm)\b/,
    reason: "find with delete or exec rm is dangerous",
  },
  {
    pattern:
      /\bpython[0-9.]*\s+-c\s+.*(?:shutil\.rmtree|os\.remove|os\.unlink)/,
    reason: "inline script executing recursive deletion is dangerous",
  },
  {
    pattern: /\bmkfs(\.|_|\s)/,
    reason: "filesystem formatting commands are dangerous",
  },
  {
    pattern: /\b(fdisk|parted|mkswap|wipefs)\b/,
    reason: "partition and disk wipe tools are dangerous",
  },
  {
    pattern: /\bdd\s+.*of=\/dev\//,
    reason: "dd to a block device can destroy data",
  },
  {
    pattern:
      /(?:curl|wget)\s+[^|]*\|\s*(?:bash|sh|zsh|fish|eval|python[0-9.]*|perl|ruby|node|\/bin\/(?:ba)?sh)/,
    reason: "piping download to shell or interpreter executes untrusted code",
  },
  {
    pattern:
      /(?:base64\s+-(?:d|-decode)|openssl\s+enc\s+-d)[^|]*\|\s*(?:bash|sh|zsh|fish|eval)/,
    reason: "piping decoded payload to shell executes untrusted code",
  },
  {
    pattern: /\b(sudo|doas|pkexec)\b|\bsu\s+([-\w]+)?/,
    reason:
      "privilege escalation (sudo/su/doas/pkexec) is disabled by default; use allowlistOnly if needed",
  },
  {
    pattern:
      /(?::\(\)\s*\{\s*:\|:&\s*(?:;\s*)?\}|(?:\b\w+\(\)\s*\{\s*\w+\s*\|\s*\w+\s*&(?:\s*;)?\s*(?:\}\s*;\s*\w+|\w+\s*\})))/,
    reason: "fork bomb",
  },
  {
    pattern: /\bchmod\s+(-[a-zA-Z]*R[a-zA-Z]*\s+)?777\s+\//,
    reason: "recursive chmod 777 on root is dangerous",
  },
  {
    pattern: /\b(?:del|erase)\s+(?:\/[fqs]\s+)+/i,
    reason: "recursive or forced Windows file deletion is dangerous",
  },
  {
    pattern: /\b(?:rmdir|rd)\s+(?:\/[sq]\s+)+/i,
    reason: "recursive Windows directory deletion is dangerous",
  },
  {
    pattern: /\b(?:format\s+[a-z]:|diskpart)\b/i,
    reason: "Windows disk formatting/partitioning commands are dangerous",
  },
  {
    pattern: /\bRemove-Item\b[^\n]*-Recurse\b[^\n]*-Force\b/i,
    reason: "recursive forced PowerShell deletion is dangerous",
  },
  {
    pattern:
      /\b(?:iwr|irm|Invoke-WebRequest|Invoke-RestMethod)\b[^|]*\|\s*(?:iex|Invoke-Expression)\b/i,
    reason:
      "piping remote PowerShell payload into Invoke-Expression executes untrusted code",
  },
];

export class CommandSandbox {
  private readonly options: SandboxOptions;

  constructor(options: SandboxOptions = {}) {
    this.options = options;
  }

  /**
   * Quick boolean check whether a command is allowed.
   */
  isAllowed(command: string): boolean {
    return this.check(command).allowed;
  }

  /**
   * Detailed check with reason when blocked.
   */
  check(command: string): SandboxCheckResult {
    const trimmed = command.trim();

    // Allowlist-only mode: must match at least one allow pattern.
    if (this.options.allowlistOnly) {
      const allowPatterns = this.options.allowPatterns ?? [];
      const matched = allowPatterns.some((p) => p.test(trimmed));
      if (!matched) {
        return {
          allowed: false,
          reason: "command not in allowlist",
        };
      }
    }

    // Check built-in deny patterns.
    for (const { pattern, reason } of DEFAULT_DENY_PATTERNS) {
      if (pattern.test(trimmed)) {
        return { allowed: false, reason: `blocked: ${reason} (dangerous)` };
      }
    }

    // Check user-provided deny patterns.
    if (this.options.denyPatterns) {
      for (const pattern of this.options.denyPatterns) {
        if (pattern.test(trimmed)) {
          return { allowed: false, reason: "blocked by custom denylist" };
        }
      }
    }

    return { allowed: true };
  }
}
