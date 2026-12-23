# Security positioning

How Champ’s controls compare to common open-source and IDE coding agents, aligned with a **security-first, local LLM** strategy.

**Note:** Named products in the tables below are **benchmark labels for security buyers**, not marketing comparisons. User-facing [README](../README.md) copy uses generic categories only.

This is not a certification or penetration-test report. For operational hardening and release checks, see [OPERATIONS.md](OPERATIONS.md) and [POLICY.md](POLICY.md).

---

## Summary

| Control area | Champ | Crush / OpenCode | Kilo Code | Aider | Claude Code |
|--------------|-------|------------------|-----------|-------|-------------|
| **Default stance** | Supervised tools; policy files + audit | Permission lists in config; `--yolo` | Permissions + optional OS sandbox | Git-centric; lighter agent policy | Vendor-hosted; enterprise trust model |
| **Secrets in config** | Refs only in JSON/YAML; keyring / SecretStorage | API keys via env / picker | Env refs; project config blocked from stealing secrets | API keys in env / config | Anthropic account |
| **Command execution** | Denylist sandbox, allowlist mode, timeouts | Allowed-tools list | OS sandbox (macOS/Linux); not on Windows | Shell via model | Sandboxed per Anthropic product |
| **Prompt injection** | PromptGuard on input + tool output | Varies | Docs emphasize injection risk with sandbox limits | Limited | Vendor mitigations |
| **Credential leakage** | SecretScanner on tool output | Not a core marketed feature | Sensitive file read rules | Not central | Vendor DLP posture |
| **Audit trail** | Hash-chained `.champ/audit.jsonl`, verify command | Not equivalent | Enterprise audit (commercial) | None | Cloud audit (commercial) |
| **Workspace boundary** | Symlink-safe path jail on file tools | Project-focused | Sandbox write limits | Repo directory | Workspace trust (IDE) |
| **Local inference** | First-class; default `champ setup` | OpenAI-compatible local | Ollama/LM Studio | Many backends | Anthropic cloud |
| **Routing transparency** | `Champ: Explain Last Routing Decision`, SmartRouter task types | Model picker / switch | Model catalog | Single model flag | Fixed vendor models |

**Champ’s bet:** combine **governed tool execution** (policy + audit + scanning) with **local models** and **task-aware routing** (including a separate **embedding** route for RAG), instead of maximizing provider count.

---

## Control layers (defense in depth)

```
User / CI prompt
    → PromptGuard + PII scan (ingress)
    → Permission profile + policy.json (allow/deny tools, paths, shell)
    → Per-tool approval (VS Code / terminal when interactive)
    → CommandSandbox (+ optional OS isolation on Linux)
    → SecretScanner on tool output
    → Hash-chained audit log
```

Enterprise operators use:

```bash
champ policy validate
# VS Code: Champ: Verify Audit Log
```

---

## Local LLM and data handling

- **Inference traffic** stays on endpoints you configure (`~/.champ/providers.json`). Default SKU is **Ollama on localhost** — see [LOCAL_CHAMP.md](LOCAL_CHAMP.md).
- **OS sandbox / network restriction** (when enabled) limits *tool* network and writes; it does **not** block LLM HTTP to your configured provider. If the agent reads a secret and sends it in a prompt, provider choice and read permissions matter — same class of issue as [Kilo’s sandbox documentation](https://kilo.ai/docs/getting-started/settings/sandboxing).
- **RAG index** stores embeddings under `~/.champ/index/`; keep disk encryption and file permissions in scope for compliance reviews.

---

## Where Champ is weaker today

Documented gaps (see [LOCAL_FIRST_GAPS_IMPLEMENTATION.md](plans/LOCAL_FIRST_GAPS_IMPLEMENTATION.md)):

1. **Windows OS-level isolation** — Linux Bubblewrap path is documented; Windows relies on sandbox + policy without full OS sandbox parity.
2. **Optional Node stack** — install `champ-ts` only when you need the legacy Ink TUI; indexing does not require it on current releases.
3. **Terminal UX for permissions** — Crush ships a polished permission flow in TUI; Champ’s Rust TUI is still catching up to Ink.

---

## Recommended deployment patterns

| Environment | Pattern |
|-------------|---------|
| Air-gapped / regulated | Rust-only install, Ollama, `read-only` or `supervised`, `champ policy validate`, no cloud endpoint |
| Team with optional cloud escalation | Local `coding` + `embedding` routes; single cloud endpoint in routing fallback chain; audit verify in CI |
| VS Code developers | Extension + shared `providers.json`; `permissionProfile: supervised`; workspace trust + policy overlay |

---

## References in this repo

- [POLICY.md](POLICY.md) — rule format and precedence
- [OPERATIONS.md](OPERATIONS.md) — SAST, signed releases, isolation env vars
- [ARCHITECTURE.md](ARCHITECTURE.md) — Safety module map
- [INSTALL.md](INSTALL.md) — Rust-first install (smaller runtime footprint)