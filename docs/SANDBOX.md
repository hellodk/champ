# Shell Sandboxing & Command Guard Rails

Champ uses three shell-execution controls with different security properties:

1. **Policy & Approval Gate (`policy_cmd.rs`)** — Evaluates `shell`, `path`, `tool`, `mcp`, `network`, `plugin`, and `subagent` rules across `managed`, `user`, and `workspace` layers, with interactive approval in `supervised` mode.
2. **Command Classifier (`cli-rs/src/agent/sandbox.rs`)** — A best-effort **UX guard rail only**, not a security boundary. It recognizes chained commands and common interpreter `-c`/`-e` payloads, then warns/blocks obvious destructive patterns.
3. **OS Isolation (`cli-rs/src/agent/jobs.rs`)** — Linux bubblewrap isolation is the shell security boundary when available. Sensitive environment variables are stripped independently (`strip_sensitive_env_std` / `strip_sensitive_env_tokio`).

## Linux (`bubblewrap`)

- **Default behavior (`Auto`)**: `build_shell_command` / `build_shell_command_std` enable OS isolation only when `bwrap` is installed and the runtime namespace probe succeeds. If it does not, shell execution fails closed instead of running on the host.
- **Fail-closed (`CHAMP_REQUIRE_OS_ISOLATION=1`)**: Fails closed if `bwrap` is unavailable or cannot create namespaces.
- **Explicit opt-out (`CHAMP_REQUIRE_OS_ISOLATION=0`)**: Deliberately runs on the host shell without `bwrap` (still strips sensitive environment variables). This is an operator opt-out.
- **Network**: Isolated by default under `bwrap`; opt in with `CHAMP_ISOLATION_ALLOW_NETWORK=1`.
- **Diagnostics**: Active status is reported in `champ doctor` and the TUI details/context view.

## Post-Edit Verification

`CHAMP_VERIFY_AFTER_EDIT` (`cli-rs/src/agent/verify.rs`) executes through `build_shell_command_std`, so it inherits both `strip_sensitive_env_std` and `bwrap` OS isolation semantics.

## Follow-Up Design: macOS & Windows

### macOS (`sandbox-exec` / Seatbelt)
- Generate a minimal per-workspace SBPL profile allowing read access to system paths (`/usr`, `/bin`, `/System`, `/Library`), read/write access to the canonical workspace and a temporary directory, and denying outbound network unless `CHAMP_ISOLATION_ALLOW_NETWORK=1`.
- `Auto` currently runs without bubblewrap on non-Linux platforms; do not treat that as OS isolation. `CHAMP_REQUIRE_OS_ISOLATION=1` fails closed there.
- Note: `sandbox-exec` is marked deprecated by Apple but remains present on macOS; evaluate Endpoint Security / App Sandbox alternatives if Apple removes it.

### Windows (Job Objects / AppContainer)
- Wrap spawned processes in a **Job Object** with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` to match Unix process-group cleanup.
- For filesystem/network confinement, run commands under a **LowBox / AppContainer** token with explicit ACL grants on the workspace directory only, omitting `internetClient` unless `CHAMP_ISOLATION_ALLOW_NETWORK=1`.
- Keep sensitive env stripping unconditionally active on all platforms.
