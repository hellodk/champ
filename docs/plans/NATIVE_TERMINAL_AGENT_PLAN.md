# Native terminal agent — category leadership plan

**Created:** 2026-12-18  
**Intent:** Make the Rust `champ` binary the **default daily driver** for terminal-native coding agents: fast install, polished interactive UX, trustworthy permissions, and intelligence (RAG + live LSP) without Node on PATH.

**Non-goals for this plan:** Rewriting the VS Code extension off TypeScript; achieving parity with every legacy Ink screen before deleting `champ-ts`; bundling language-server binaries.

**Related:** [LOCAL_FIRST_GAPS_IMPLEMENTATION.md](LOCAL_FIRST_GAPS_IMPLEMENTATION.md), [RUST_CLI_POST_DEPRECATION_PLAN.md](RUST_CLI_POST_DEPRECATION_PLAN.md), [PRODUCTION_UX_IMPLEMENTATION_PLAN.md](../PRODUCTION_UX_IMPLEMENTATION_PLAN.md), [INSTALL.md](../INSTALL.md), [SECURITY_POSITIONING.md](../SECURITY_POSITIONING.md).

---

## 1. Definition of “win”

A neutral evaluator (new hire, no IDE) should be able to:

1. Install with **one command**, no Node/npm/pnpm.
2. Complete **first chat** against local inference in **under three minutes** on a laptop with Ollama already running.
3. Use the **native TUI** for a full afternoon of refactors without switching to the legacy Ink stack (`CHAMP_DISABLE_RUST_TUI` unset).
4. **Trust** mutating tool proposals: readable previews, policy context, durable allow rules, and optional hash-chained audit.
5. **Navigate** the codebase faster than grep-only agents: hybrid `codebase_search` plus `lsp_*` when precision matters.
6. Run on **Linux, macOS, and Windows** from signed release artifacts.

### 1.1 Scorecard (track monthly)

| Metric | Target (v3.0 terminal milestone) | Measurement |
|--------|----------------------------------|-------------|
| Cold start TUI → first token | &lt; 2.5 s on M-series Mac, &lt; 4 s on Linux CI runner | `hyperfine champ` + scripted prompt |
| Install steps (documented happy path) | 2 commands (`curl` + `champ setup`) | Doc audit |
| Ink dependency for default TTY session | **0** | `CHAMP_INSTALL_TS` not required in INSTALL primary path |
| Approval UX completeness | Diff + shell + path + isolation on all mutating tools | Golden TUI snapshots / integration test |
| Index freshness | `index --watch` running in background during TUI | E2E temp workspace |
| Windows rust release | Published triple + green CI | Release workflow |
| User-reported “permission confusion” | Zero P0 bugs open | Issue label `terminal-permissions` |

---

## 2. Current baseline (Dec 2026)

| Layer | Status | Primary code |
|-------|--------|--------------|
| Static `champ` binary | Shipped | `cli-rs/`, `scripts/install.sh` |
| Agent loop, MCP, RPC, policy, audit | Shipped | `cli-rs/src/agent/`, `policy_cmd.rs`, `audit_log.rs` |
| Native index rebuild/watch | Shipped (PR #398) | `cli-rs/src/index_cmd.rs` |
| Headless LSP pool | Shipped (initial) | `cli-rs/src/lsp_manager.rs` |
| Ratatui TUI | **Preview** | `cli-rs/src/tui_app.rs` |
| Ink TUI (reference UX) | Production parity superset | `src/tui/screens/*` |
| Provider wizard (rich) | Ink/TS-heavy | `src/config/runWizard.ts`, `src/tui/screens/onboarding.tsx` |
| Tool activity cards + expanders | Ink only | `src/tui/screens/tool-activity-card.tsx`, `src/tui/tool-card-model.ts` |
| Approval panel (diff, policy, isolation) | Ink only (rich); Rust minimal | `src/tui/screens/approval.tsx` vs `tui_app.rs` `pending_approval` |
| Release matrix | Partial (linux gnu, macOS arm64) | `.github/workflows/release.yml` |

**Strategic wedge (keep and surface in terminal):** governed execution (policy + audit + scanners), task-aware routing with explainability, local-default SKU, hybrid RAG. Terminal category leaders optimize for **feel** and **permission clarity**; this plan closes that gap while **advertising controls in-product**, not only in docs.

---

## 3. Architecture target

```
curl install.sh
    → champ setup (Rust interactive, Ollama-first)
    → champ                    # ratatui default on TTY
         ├─ ChatWorker ── agent loop (cli-rs/src/agent/mod.rs)
         ├─ RpcRuntime ── approve_tool, abort, sessions (rpc.rs)
         ├─ Tool cards UI ── port of tool-card-model (new: cli-rs/src/tui/tool_cards.rs)
         ├─ Approval overlay ── previews from agent tool metadata (new: cli-rs/src/tui/approval.rs)
         └─ Status rail ── route, index, LSP, MCP summaries (extend tui_app.rs)
```

**Principle:** One event shape for tool lifecycle (start → preview → approval → end) shared by RPC clients and TUI. Ink remains reference implementation until Rust parity sign-off; then shrink `champ-ts` to optional legacy.

---

## 4. Workstreams (implementation detail)

### WS-1 — Permission and trust UX (P0)

**Problem:** Rust TUI approves tools with name + description string. Ink shows diff previews, policy profile, target paths, sandbox isolation, and warnings — the difference between “enterprise safe” and “feels scary.”

#### WS-1.1 Structured tool previews in the agent layer

| Step | Work | Files |
|------|------|-------|
| 1.1.1 | Define `ToolPreview` struct mirroring TS `ToolPreview` (type: diff \| shell \| text, content, label, target_paths, cwd, isolation, warning) | New `cli-rs/src/agent/tool_preview.rs`; export from `agent/mod.rs` |
| 1.1.2 | Populate previews in mutating tool handlers before approval callback (`edit_file`, `write_file`, `apply_hunks`, `run_terminal_cmd`, `delete_file`) | `cli-rs/src/agent/tools.rs` (and related modules) |
| 1.1.3 | Extend approval channel: `(tool_name, preview, policy_summary, reply_tx)` instead of plain description | `cli-rs/src/agent/mod.rs`, `tui_app.rs`, `rpc.rs` `approve_tool` params |
| 1.1.4 | JSON-RPC: add optional `preview` object on `tool_approval_required` events | `cli-rs/src/rpc.rs` + [SDK.md](../SDK.md) |

**Acceptance:**

- [ ] Integration test: `edit_file` approval event includes at least one diff hunk line in preview JSON.
- [ ] `run_terminal_cmd` preview shows command string + cwd + isolation mode when Bubblewrap active.
- [ ] Read-only profile blocks with visible policy line (no silent deny).

#### WS-1.2 Ratatui approval overlay

| Step | Work | Files |
|------|------|-------|
| 1.2.1 | Port visual layout from Ink `ApprovalPanel` (border color by profile, truncated diff, key hints) | New `cli-rs/src/tui/approval.rs` |
| 1.2.2 | Keymap: `y`/`n`, `a` always-allow tool, `A` always-allow tool+args hash (match Ink semantics) | `tui_app.rs`, reuse `is_always_allow_approval_input` |
| 1.2.3 | Persist allow rules to session + optional `.champ/allowlist.json` (document precedence in POLICY.md) | New `cli-rs/src/allowlist.rs` or extend policy layer |
| 1.2.4 | Terminal width: viewport-safe 60–140 cols (reuse logic from PRODUCTION_UX #357) | `approval.rs` + `tui_app` layout |

**Acceptance:**

- [ ] Manual QA checklist (append to `docs/OPERATIONS.md` § terminal QA): diff colors, 80-col and 132-col terminals.
- [ ] Vitest/Rust: snapshot tests for preview serialization (no ANSI in golden files).

**Estimate:** 2 weeks.

---

### WS-2 — Tool activity cards in Rust TUI (P0)

**Problem:** Ink typed expanders (`ToolActivityCard`, `buildToolCardModel`) make long runs legible. Rust TUI shows sparse status text.

#### Tasks

| # | Task | Files |
|---|------|-------|
| 2.1 | Port `buildToolCardModel` logic to Rust (families: file, shell, search, lsp, mcp, git) | `cli-rs/src/tui/tool_cards.rs` |
| 2.2 | Maintain `Vec<ToolRecord>` in TUI state (id, name, args summary, status, duration, exit_code, output tail) | `tui_app.rs` `AppState` |
| 2.3 | Subscribe agent loop to tool lifecycle hooks (already partially present — unify) | `agent/mod.rs` callbacks |
| 2.4 | `Ctrl-E` expand detailed card; collapsed default shows family · title · status · duration | Match `src/tui/screens/tool-activity-card.tsx` |
| 2.5 | Scrollback: cap retained records; full output on disk under `.champ/transcripts/` optional | Align with session JSONL |

**Acceptance:**

- [ ] E2E script: run prompt that invokes `grep_search` + `edit_file`; TUI shows two cards with distinct families.
- [ ] Expanded shell card shows exit code and last N lines stderr.

**Estimate:** 2–3 weeks (can overlap WS-1).

---

### WS-3 — Daily-driver screen parity (P0 → P1)

**Inventory** (Ink → Rust):

| Screen | Priority | Rust deliverable |
|--------|----------|------------------|
| Chat + streaming | P0 | Done (harden: backpressure, markdown-lite) |
| Approval | P0 | WS-1 |
| Tool cards | P0 | WS-2 |
| Sessions list/resume | P0 | Modal or `F6`; wire `session_cmd.rs` |
| Model / route picker | P0 | Extend `OverlayModal::ModelPicker` with routing task types |
| Onboarding / setup entry | P0 | `F1` → spawn `champ setup` subprocess or inline wizard (WS-4) |
| Settings (behavior) | P1 | `config.yaml` keys from CONFIG.md subset |
| Tasks (queued turns + shell jobs) | P1 | Read `.champ/jobs/` + team queue; kill job `X` |
| Integrations (MCP/LSP) | P2 | Read-only status first; edit via docs link |
| Diagnostics | P2 | Surface `champ doctor` + last routing explanation |

#### WS-3.1 Session UX

| Step | Work |
|------|------|
| 3.1.1 | `SessionPicker` modal: list IDs, created time, first user line truncated |
| 3.1.2 | Resume loads JSONL via `session` module; `--session` flag parity |
| 3.1.3 | Delete with confirmation; optional `champ sessions prune` |

**Files:** `cli-rs/src/session.rs`, `tui_app.rs`, `main.rs`.

#### WS-3.2 Context rail (wide terminals)

Port `context-rail.tsx`: model id, route reason, token budget %, permission profile, index status.

**Trigger:** terminal width ≥ 100 cols; hide below to save space (PRODUCTION_UX #356).

**Estimate:** 4–6 weeks for P0 screens; +3 weeks for P1.

---

### WS-4 — Zero-friction install and first run (P0)

**Problem:** Category leaders win on “download → chat.” Champ’s story is Rust-first but wizard depth still lives on Ink.

#### Tasks

| # | Task | Detail | Files |
|---|------|--------|-------|
| 4.1 | `champ setup` interactive parity | Steps: detect Ollama → pull default models → write `providers.json` → embedding route → run `index --rebuild` (optional skip) → print `champ` | `cli-rs/src/setup.rs` |
| 4.2 | Non-interactive flags | `champ setup --yes --ollama` for CI/docs | same |
| 4.3 | First TUI launch | If no providers: overlay onboarding (not raw error); button runs setup | `tui_app.rs` |
| 4.4 | `champ doctor` in TUI footer | Green/yellow/red dot; `F12` opens doctor modal | `doctor_cmd.rs`, TUI |
| 4.5 | Narrow provider SKU (F workstream) | Default setup shows **local + one OpenAI-compatible slot**; cloud vendors behind `champ provider add --advanced` | `setup.rs`, CONFIG.md, onboarding copy |

**Acceptance:**

- [ ] Fresh VM script in CI: install.sh → setup --yes → `champ -p "hello"` exits 0 with Ollama mock or fixture provider.
- [ ] INSTALL.md primary path never mentions Node.

**Estimate:** 2 weeks (overlaps LOCAL_FIRST G5/G8).

---

### WS-5 — Intelligence loop in the terminal (P1)

**Goal:** Out-navigate grep-only terminal agents without duplicating IDE depth.

#### WS-5.1 Router + RAG visibility

| # | Task | Files |
|---|------|-------|
| 5.1.1 | Status line: `route_label` from last `SmartRouter` decision (coding vs embedding vs fallback) | `tui_app.rs`, agent router hooks |
| 5.1.2 | Command: `champ routing explain` (already in product) → bind to `F8` in TUI | CLI + TUI |
| 5.1.3 | After index watch starts, show `index: live` in rail | `index_cmd` watcher callback → TUI channel |

#### WS-5.2 LSP ergonomics

| # | Task | Files |
|---|------|-------|
| 5.2.1 | Post-`edit_file` auto-prompt: offer `wait_for_diagnostics` (config `terminal.autoDiagnostics: true`) | `agent/mod.rs`, config schema |
| 5.2.2 | TUI notice when diagnostics return errors (mirror TS TUI post-edit notice) | `tui_app.rs` |
| 5.2.3 | `champ lsp doctor` subcommand: list configured servers, spawn test, exit code | `lsp_manager.rs` |
| 5.2.4 | System prompt section: when to use LSP vs search (port `LSP_VS_RETRIEVAL_GUIDANCE`) | Rust prompt builder |

#### WS-5.3 Search quality sprint

| # | Task | Files |
|---|------|-------|
| 5.3.1 | `codebase_search --explain` debug (vector vs keyword weights) | `index_search.rs` |
| 5.3.2 | Tune blend using fixture queries under `test/fixtures/index/` | tests |

**Acceptance:**

- [ ] Scripted refactor on TS sample repo: agent uses `lsp_definition` then `edit_file`; diagnostics surfaced in TUI.

**Estimate:** 3 weeks.

---

### WS-6 — Terminal execution feel (P1)

**Goal:** Match expectations for shell tools, background work, and clean shutdown.

| # | Task | Detail |
|---|------|--------|
| 6.1 | Tasks panel | List `.champ/jobs/` with PID, command tail, kill key |
| 6.2 | Orphan prevention | On TUI exit, SIGTERM children; integration test |
| 6.3 | Containment presets | `ci` / `dev` / `readonly` profiles map to timeout + background + sandbox flags (CODING_INTELLIGENCE §B3) |
| 6.4 | Streaming output | For long `run_terminal_cmd`, stream chunks to tool card while running |

**Files:** `cli-rs/src/terminal_jobs.rs` (if exists) or agent job module, `tui_app.rs`.

**Estimate:** 2 weeks.

---

### WS-7 — Distribution and platform parity (P0 Windows)

| # | Task | Detail |
|---|------|--------|
| 7.1 | Release `x86_64-pc-windows-msvc` | `.github/workflows/release.yml`, smoke test |
| 7.2 | `install.ps1` or documented scoop/winget manifest | `scripts/` |
| 7.3 | Windows LSP stdio encoding hardening | `lsp_manager.rs` (risk from post-deprecation B.3) |
| 7.4 | macOS x86_64 + linux arm64 | P1 after Windows |
| 7.5 | Signed binaries + documented `sha256` verify | RELEASING.md |

**Acceptance:**

- [ ] Windows dev runs TUI + `index --rebuild` without WSL.

**Estimate:** 2–3 weeks.

---

### WS-8 — In-terminal differentiators (P1)

Controls that category leaders under-market; Champ should **show**, not hide:

| # | Feature | Implementation |
|---|---------|----------------|
| 8.1 | Audit tail | `F9` modal: last 20 audit events, hash status |
| 8.2 | Policy snapshot | Show active profile + path to `policy.json` |
| 8.3 | Prompt guard blocks | When ingress blocked, explicit TUI message (not empty fail) |
| 8.4 | Export session for compliance | `champ sessions export --redact` |

**Files:** `audit_log.rs`, `policy_cmd.rs`, `tui_app.rs`.

**Estimate:** 1 week.

---

### WS-9 — Retire Ink from the default path (P2 gate)

**Preconditions:** WS-1–WS-4 P0 acceptance complete; 2 weeks dogfood on Rust-only PATH.

| # | Task |
|---|------|
| 9.1 | Change default: TTY → ratatui; document `CHAMP_USE_INK_TUI=1` + `champ-ts` escape hatch |
| 9.2 | Remove `CHAMP_DISABLE_RUST_TUI` double-negative (alias deprecated one release) |
| 9.3 | CI: add `terminal-daily-driver` job running E2E against rust TUI only |
| 9.4 | Shrink npm tarball scope: TUI optional download |

**Estimate:** 1 week + deprecation period.

---

## 5. Test and CI strategy

| Layer | What to add |
|-------|-------------|
| Unit | `tool_preview.rs`, `tool_cards.rs`, `allowlist.rs` |
| Integration | `cli-rs/tests/terminal_approval.rs` — mock approve callback |
| E2E | `test/e2e/terminal-rust-tui.sh` — pexpect or `champ --rpc` driver |
| Golden | Terminal screenshots optional; prefer RPC event goldens for stability |
| Perf | `hyperfine` job in CI (non-blocking) tracking cold start regression |
| Manual | Terminal QA checklist in OPERATIONS.md (WS-1.2) |

**RPC-first testing:** Drive the same scenarios against Ink and Rust TUIs via `approve_tool` / stream events until Ink removal (post-deprecation D.1).

---

## 6. Release sequencing

| Milestone | Contents | User-visible version |
|-----------|----------|----------------------|
| **M1 — Trust** | WS-1 + WS-2 | Minor bump; blog: “terminal approvals you can read” |
| **M2 — Daily driver** | WS-3 P0 + WS-4 | Minor; INSTALL “terminal-only week” guide |
| **M3 — Platform** | WS-7 Windows | Patch/minor; platform table complete |
| **M4 — Intelligence** | WS-5 + WS-6 P1 | Minor; emphasize RAG+LSP loop |
| **M5 — Ink optional** | WS-9 | Major if default flip; migration note in DEPRECATE_TS_CLI |

Suggested calendar (one team, parallel where noted):

```mermaid
gantt
    title Native terminal agent milestones (indicative)
    dateFormat YYYY-MM-DD
    section P0
    WS-1 Permissions     :w1, 2026-12-22, 14d
    WS-2 Tool cards      :w2, 2026-12-22, 18d
    WS-4 Setup           :w4, 2026-12-25, 14d
    WS-3 Sessions/P0     :w3, 2026-01-12, 28d
    WS-7 Windows release :w7, 2026-01-15, 21d
    section P1
    WS-5 Intelligence    :w5, 2026-02-10, 21d
    WS-6 Terminal jobs   :w6, 2026-02-10, 14d
    WS-8 Differentiators :w8, 2026-02-24, 7d
    section Gate
    WS-9 Ink optional    :w9, 2026-03-10, 7d
```

---

## 7. Risks and mitigations

| Risk | Mitigation |
|------|------------|
| Ratatui layout drift vs Ink | Shared RPC golden tests; single `ToolRecord` schema |
| Windows LSP flake | Feature-flag headless LSP on Windows until 7.3 passes |
| Scope creep (full settings UI) | P1 read/write only documented CONFIG keys |
| Local model latency hurts “feel” | Stream tokens early; show route + model in rail; optional small default model |
| Security UX slows power users | Always-allow rules + autonomous profile documented with audit |

---

## 8. Ownership map

| Workstream | Primary tree | Reviewers |
|------------|--------------|-----------|
| WS-1, WS-2, WS-3 | `cli-rs/src/tui_app.rs`, new `cli-rs/src/tui/*` | Terminal UX + safety |
| WS-4 | `cli-rs/src/setup.rs` | Config/providers |
| WS-5 | `agent/`, `lsp_manager.rs`, `index_search.rs` | Agent intelligence |
| WS-6 | agent jobs, sandbox | Safety |
| WS-7 | `.github/workflows/`, `install.sh` | Release |
| WS-8 | `audit_log.rs`, `policy_cmd.rs` | Enterprise |
| Ink reference | `src/tui/screens/` | Parity reference only until WS-9 |

---

## 9. Immediate next PRs (suggested order)

1. **PR-A:** `ToolPreview` struct + approval JSON in RPC (WS-1.1, no UI).
2. **PR-B:** Ratatui `ApprovalPanel` wired to previews (WS-1.2).
3. **PR-C:** `ToolRecord` + collapsed cards (WS-2.1–2.3).
4. **PR-D:** Session picker modal (WS-3.1).
5. **PR-E:** `champ setup` interactive enhancements (WS-4.1).

Each PR: unit or RPC tests, entry in this doc’s checklist, no dependency on legacy TUI default change until M5.

---

## 10. Checklist (living)

- [x] WS-1 approval previews end-to-end (Rust `tool_preview`, TUI overlay, RPC `preview` field)
- [x] WS-2 tool cards + expand (collapsed cards in transcript; Ctrl-E detail overlay)
- [x] WS-3 P0 screens (sessions F6, context rail ≥100 cols, onboarding F1, doctor F12)
- [x] WS-4 setup without Node (`champ setup --yes` / `--ollama` quick path)
- [x] WS-5 routing + diagnostics notice (F8 explain, post-edit / LSP notices, index rail)
- [x] WS-6 tasks panel + orphan test (F7 jobs, kill on exit)
- [x] WS-7 Windows release artifact (`x86_64-pc-windows-msvc` matrix + `scripts/install.ps1`)
- [x] WS-8 audit/policy modals (F9 audit, F10 policy, sessions export --redact)
- [x] WS-9 default TUI flip (`CHAMP_USE_INK_TUI=1` escape; `CHAMP_DISABLE_RUST_TUI` deprecated alias)

When all boxes are checked, update [DEPRECATE_TS_CLI.md](../DEPRECATE_TS_CLI.md) capability table and [LOCAL_FIRST_GAPS_IMPLEMENTATION.md](LOCAL_FIRST_GAPS_IMPLEMENTATION.md) (close G5, G6).
