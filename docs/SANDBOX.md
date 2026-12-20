# Shell Sandboxing & Command Guard Rails

Champ layers three independent controls for shell execution:

1. **Policy & Approval Gate (`policy_cmd.rs`)** — Evaluates `shell`, `path`, `tool`, `mcp`, `network`, `plugin`, and `subagent` rules across `managed`, `user`, and `workspace` layers, with interactive approval in `supervised` mode.
2. **Command Classifier (`cli-rs/src/agent/sandbox.rs`)** — A **UX guard rail**, *not* a hard security boundary. It splits chained commands (`;`, `&&`, `||`, `|`) while respecting quotes and warns/blocks obvious destructive patterns (`sudo`, `rm -rf /`, `rm -r -f /`, `git reset --hard`, `git push --force`, `git clean -fd`, `find / -delete`, `chmod -R 777 /`, `chown -R ... /`, `shred`, `truncate -s 0`, pipe-to-shell, `mkfs`/`dd`).
3. **OS Isolation (`cli-rs/src/agent/jobs.rs`)** — Kernel-level containment around shell execution and sensitive environment variable stripping (`strip_sensitive_env_std` / `strip_sensitive_env_tokio`).

## Linux (`bubblewrap`)

- **Default behavior (`Auto`)**: When `bwrap` is installed and the runtime unprivileged namespace probe succeeds, `build_shell_command` / `build_shell_command_std` enable OS isolation automatically.
- **Fail-closed (`CHAMP_REQUIRE_OS_ISOLATION=1`)**: Fails closed if `bwrap` is unavailable or cannot create namespaces.
- **Explicit opt-out (`CHAMP_REQUIRE_OS_ISOLATION=0`)**: Runs on the host shell without `bwrap` (still strips sensitive environment variables).
- **Network**: Isolated by default under `bwrap`; opt in with `CHAMP_ISOLATION_ALLOW_NETWORK=1`.
- **Diagnostics**: Active status is reported in `champ doctor` and the TUI details/context view.

## Post-Edit Verification

`CHAMP_VERIFY_AFTER_EDIT` (`cli-rs/src/agent/verify.rs`) executes through `build_shell_command_std`, so it inherits both `strip_sensitive_env_std` and `bwrap` OS isolation semantics.

## Follow-Up Design: macOS & Windows

### macOS (`sandbox-exec` / Seatbelt)
- Generate a minimal per-workspace SBPL profile allowing read access to system paths (`/usr`, `/bin`, `/System`, `/Library`), read/write access to the canonical workspace and a temporary directory, and denying outbound network unless `CHAMP_ISOLATION_ALLOW_NETWORK=1`.
- Probe `/usr/bin/sandbox-exec` once at startup before enabling `Auto` mode; fail closed if `CHAMP_REQUIRE_OS_ISOLATION=1` and unavailable.
- Note: `sandbox-exec` is marked deprecated by Apple but remains present on macOS; evaluate Endpoint Security / App Sandbox alternatives if Apple removes it.

### Windows (Job Objects / AppContainer)
- Wrap spawned processes in a **Job Object** with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` to match Unix process-group cleanup.
- For filesystem/network confinement, run commands under a **LowBox / AppContainer** token with explicit ACL grants on the workspace directory only, omitting `internetClient` unless `CHAMP_ISOLATION_ALLOW_NETWORK=1`.
- Keep sensitive env stripping unconditionally active on all platforms.
