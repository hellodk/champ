# TS CLI sunset, UX hardening, and README refresh

**Created:** 2026-12-23  
**Branch context:** Merged to `master` via PRs [#523](https://github.com/hellodk/champ/pull/523) and [#524](https://github.com/hellodk/champ/pull/524); patch release [#521](https://github.com/hellodk/champ/pull/521) (`v2.22.1`) tracks automated version bump.  
**Audience:** Maintainers shipping **one boring headless path** (Rust `champ`) and **one IDE path** (VS Code extension), without a third “which binary?” story.

**Related (do not duplicate — link and execute in order here):**

| Document | Role |
|----------|------|
| [DEPRECATE_TS_CLI.md](../DEPRECATE_TS_CLI.md) | Phases 0–4 **complete**; historical capability matrix |
| [plans/RUST_CLI_POST_DEPRECATION_PLAN.md](RUST_CLI_POST_DEPRECATION_PLAN.md) | Rust gaps: delegate removal, release matrix, ratatui parity |
| [PRODUCTION_UX_IMPLEMENTATION_PLAN.md](../PRODUCTION_UX_IMPLEMENTATION_PLAN.md) | Ink TUI + VS Code webview issues #336–#341, #356–#361 |
| [plans/NATIVE_TERMINAL_AGENT_PLAN.md](NATIVE_TERMINAL_AGENT_PLAN.md) | Terminal “daily driver” scorecard |
| [IMPLEMENTATION_PLAN.md](../IMPLEMENTATION_PLAN.md) | CI gates, issue truth for #364 children |

---

## 1. Goals

| # | Goal | Done when |
|---|------|-----------|
| G1 | **Sunset `champ-ts` / `dist/cli.js` for end users** | Install docs and `install.sh` never imply Node for agent work; npm `champ-ts` binary **deprecated then removed**; `cli-rs/src/ts_delegate.rs` deleted |
| G2 | **Address Dec 2026 UX / production findings** | Single default TUI (Ratatui), webview shell thinned, CLI↔IDE behavior documented and tested, CI green on all required platforms |
| G3 | **README matches reality** | Rust-first quickstart, honest category positioning (no third-party product names), sunset timeline, no stale “rebuild via champ-ts” strings |
| G4 | **Maximum Rust (TUI + extension)** | One authoritative agent runtime in `cli-rs/`; Ratatui-only TUI; extension delegates turn execution to bundled `champ` RPC — thin TS host + JS webview only ([DECISION_MAXIMUM_RUST.md](DECISION_MAXIMUM_RUST.md), **proposed — joint review**) |

**Explicit scope split:**

- **In scope:** Headless CLI, Ink TUI retirement, `champ-ts` packaging, user-facing docs, **extension agent loop convergence onto Rust RPC** (phased MR-0…MR-4 in decision record).
- **In scope but bounded:** TypeScript **glue** for `vscode.*` and **Preact webview** UI — not a second full agent implementation.
- **Out of scope:** Rewriting the webview as Rust/Ratatui; marketplace publishing process mechanics.

---

## 2. Findings → workstreams (from code review)

| Finding | Workstream | Primary deliverable |
|---------|------------|---------------------|
| Split personality (Ratatui / Ink / `main.js` / Preact) | **W-UX** | Ratatui P0 parity → remove Ink from install path |
| Monoliths (`app.tsx` ~4k, `main.js` ~2.7k, `chat-view-provider.ts` ~2.3k) | **W-UX** | Second-pass decomposition + delete dead `main.js` after Preact owns chat |
| Dual agent runtime (Rust CLI vs TS extension) | **W-PARITY** · **W-RUST-EXT** | Single Rust agent via RPC; extension TS shrinks to glue ([DECISION_MAXIMUM_RUST.md](DECISION_MAXIMUM_RUST.md)) |
| TS escape hatches (`CHAMP_USE_TS_CLI`, Playwright, Ink) | **W-SUNSET** | Per-path native replacement or “remote browser only” |
| CI / release instability | **W-GATE** | Green `ci.yml` on `master`; full `rust-binaries` matrix |
| Low external adoption | **W-DOCS** | README positioning + support expectations (not a code fix) |
| Issues marked implemented but monolith line count unchanged | **W-VERIFY** | Manual QA + metric gates below |

---

## 3. Dependency graph

```mermaid
flowchart TD
  GATE["W-GATE: CI + release green"]
  RUST["W-RUST: zero TS delegate on hot paths"]
  RAT["W-RAT: Ratatui P0 parity"]
  INK["W-INK: remove Ink / champ-ts CLI"]
  WV["W-WV: shrink main.js + provider"]
  REXT["W-RUST-EXT: extension → champ RPC"]
  README["W-DOCS: README + INSTALL sync"]
  NPM["W-NPM: deprecate champ-ts package"]

  GATE --> RUST
  GATE --> RAT
  RUST --> INK
  RAT --> INK
  WV --> README
  REXT --> WV
  RUST --> REXT
  INK --> NPM
  RUST --> README
  GATE --> README
```

**Parallelism:** **W-WV** (webview shell) can run alongside **W-RAT** once **W-GATE** is green. **W-RUST-EXT** depends on **W-PARITY** RPC stability and should follow or overlap **MR-1** in [DECISION_MAXIMUM_RUST.md](DECISION_MAXIMUM_RUST.md). **W-NPM** is last (breaking change).

---

## 4. W-GATE — Release and CI (1–2 weeks, blocking)

**Problem:** “Production ready” requires a green default branch and install smoke on tagged releases.

| Step | Action | Owner files |
|------|--------|-------------|
| G.1 | Triage failing job(s) on `release/v2.22.1` / current PR (`gh run view`, reproduce `windows-latest` locally if needed) | `.github/workflows/ci.yml`, `test/e2e/*` |
| G.2 | Fix strict turn-state / LSP diagnostics regressions on branch under review | `src/agent/*`, `cli-rs/src/lsp*` |
| G.3 | Ensure **Rust CLI** job + full unit matrix pass on Linux/macOS/Windows | `cli-rs/`, `scripts/local-ci.sh` |
| G.4 | Ship **P0** release triples: `x86_64-pc-windows-msvc`, `x86_64-apple-darwin`, existing linux-gnu + aarch64-apple-darwin | `.github/workflows/release.yml`, `install.sh` |
| G.5 | Post-merge smoke: `CHAMP_INSTALL_TS=0 ./install.sh` → `champ doctor`, `champ --tui` (scripted exit), `champ index --rebuild` in temp repo | `scripts/release-install-smoke.sh` |

**Acceptance:** Required GitHub checks green on `master`; latest release assets include Windows x64; README CI badge reflects green builds.

---

## 5. W-RUST — Close remaining native gaps (3–5 weeks)

Execute [RUST_CLI_POST_DEPRECATION_PLAN.md](RUST_CLI_POST_DEPRECATION_PLAN.md) workstreams **A–C, E, F** with this **delegate inventory** (audit in first PR):

| Command / path | Today | Target |
|----------------|-------|--------|
| `CHAMP_USE_TS_CLI=1` / `ts_delegate::forward` | Opt-in full CLI re-exec | **Remove** after parity sign-off |
| `CHAMP_USE_INK_TUI=1` | Ink via `champ-ts` | **Remove** after W-RAT |
| Browser / Playwright agent tools | TS adapter | Rust **remote WebDriver** path only, or documented corp gateway; TS path deleted |
| `champ-ts` in docs for `index --rebuild` | Stale in some tables | Align with `cli-rs/src/index_builder.rs` (native rebuild) |

| Step | Action |
|------|--------|
| R.1 | Add `test/integration/rust-no-ts-delegate.test.ts` (or Rust integration test): `CHAMP_INSTALL_TS=0` exercise rebuild, LSP tools, browser stub, team run — **no** `node` on PATH |
| R.2 | Port or narrow any remaining `main.rs` messages that reference Ink/`champ-ts` for commands that are already native |
| R.3 | Headless LSP: complete **B.3–B.5** acceptance in post-deprecation plan (diagnostics in agent loop on current branch) |
| R.4 | Provider wizard: Rust `champ setup` + `provider add` interactive (**C.1–C.4**) |
| R.5 | Delete delegate code path: remove `use_ts_cli()`, `forward_ts()`, `ts_delegate` module; keep compile-time stub only in dev `scripts/champ` if needed — **done** (#527) |

**Gate:** R.5 merges only after R.1 integration test is green in CI without `champ-ts` installed.

---

## 6. W-RAT — Ratatui becomes the only terminal UI (6–8 weeks, overlaps R)

Follow [NATIVE_TERMINAL_AGENT_PLAN.md](NATIVE_TERMINAL_AGENT_PLAN.md) §3–5 and post-deprecation **Workstream D**.

| P0 screen (Ink reference) | Rust file | Parity criterion |
|---------------------------|-----------|------------------|
| Chat + tool cards + approvals | `cli-rs/src/tui/` | Tool start/end, approval modal, abort |
| Sessions list / resume | `cli-rs/src/tui/` | List, switch, delete |
| Models / route display | `cli-rs/src/tui/` | Human labels; no raw IDs in default row |
| Settings (behavior keys) | `cli-rs/src/tui/` | Read/write keys in `CONFIG.md` |

| Step | Action |
|------|--------|
| T.1 | Screen inventory PR: Ink `src/tui/screens/*` → ratatui checklist with P0/P1/P2 |
| T.2 | Share **RPC/JSONL event shapes** between Ink integration tests and ratatui harness (one fixture, two frontends) — **done:** `test/fixtures/tui/worker-*.json` + `tui_shared_fixture.rs` + `tui-worker-jsonl-parity.test.ts` |
| T.3 | Port approval UX richness (diff preview, policy snippet) — reference `src/tui/screens/approval.tsx` — **done:** `worker-approval-v1.json`, `approval_ui.rs` policy summary + read-only hint/border (Ink parity) |
| T.4 | Port typed tool cards — reuse renderer **logic** from `src/tui/tool-renderers/` (copy pure functions to Rust or share via JSON schema + snapshots) — **done (labels + harness):** `tool-family-labels-v1.json`, `worker-toolcards-v1.json`, Ink/Rust family parity tests + shared fixture replay |
| T.5 | Manual QA matrix: 60/80/100/140 cols × 20/28/40 rows (same as [PRODUCTION_UX_IMPLEMENTATION_PLAN.md](../PRODUCTION_UX_IMPLEMENTATION_PLAN.md) §5) on **Ratatui only** — **automated:** `all_worker_fixtures_survive_wverify_terminal_matrix` + `matrix_contains` in fixtures; interactive sign-off optional (`W-VERIFY_V1_CHECKLIST.md`) |
| T.6 | Flip default: Ink undocumented in INSTALL/USER_GUIDE primary flow; `champ --tui` never spawns Node — **done** for user docs (README + INSTALL + USER_GUIDE); env vars remain in migration/DEPRECATE until v3 |

**Acceptance:** New user on Rust-only install completes afternoon session without Ink; Ink path undocumented in README primary flow.

---

## 7. W-INK + W-NPM — TS CLI sunset (2–3 weeks after W-RAT + W-RUST gates)

### Phase A — Deprecation (minor release `v2.23.x`)

| Step | Action |
|------|--------|
| I.1 | `package.json`: mark `champ-ts` bin deprecated in `postinstall` warning + `CHANGELOG` |
| I.2 | `install.sh`: stop installing `champ-ts` unless `CHAMP_INSTALL_TS=1`; print deprecation notice |
| I.3 | Keep `dist/cli.js` build for **extension dev** and CI parity tests only |
| I.4 | Update [DEPRECATE_TS_CLI.md](../DEPRECATE_TS_CLI.md) with **Phase 5 — Removal** table |

### Phase B — Removal (major release `v3.0.0`)

| Step | Action |
|------|--------|
| I.5 | Remove npm global binary `champ-ts`; shrink npm tarball to extension-only artifacts **or** stop publishing npm CLI entirely (VSIX remains primary IDE distribution) |
| I.6 | Delete or gate `src/cli.ts` entry from production bundle; retain `esbuild` target `extension` only |
| I.7 | Remove Ink tree `src/tui/` **or** move to `archive/ink-tui/` with license note — no runtime import from extension |
| I.8 | Remove `CHAMP_USE_TS_CLI`, `CHAMP_USE_INK_TUI`, `CHAMP_INSTALL_TS` from user docs (retain one paragraph in OPERATIONS for maintainers) |

**Acceptance:** `rg 'champ-ts' README.md docs/INSTALL.md` only hits historical/ops sections; `cli-rs` has no `ts_delegate`.

---

## 8. W-UX — Address maintainability findings (ongoing, 4–8 weeks)

Production UX milestone #364 closed; **line-count and manual QA debt remains**.

### W-VERIFY (1 week)

| Step | Action |
|------|--------|
| V.1 | Run §5 manual QA from [PRODUCTION_UX_IMPLEMENTATION_PLAN.md](../PRODUCTION_UX_IMPLEMENTATION_PLAN.md); attach artifact to GitHub discussion |
| V.2 | Add CI guard: fail if `webview-ui/static/main.js` grows above budget **or** require `# champ-mainjs-budget` waiver comment — **done:** `build-sync.test.ts` enforces **1500** lines (V.3) |
| V.3 | Target metrics: `main.js` &lt; 1500 lines, `app.tsx` deleted with Ink, `chat-view-provider.ts` &lt; 1800 lines (split message routing) |

### W-WV — Webview second pass

| Step | Action |
|------|--------|
| W.1 | Audit `main.js` for remaining composer/tool/session DOM — migrate or delete — **done:** `main.js` is thin bootstrap (~350 lines) delegating to `mountChatInputArea`, `mountChatSessionTabBar`, stream/listener modules, provider `webview-message-router.ts`; budget &lt;1500 enforced in CI |
| W.2 | Extract `chat-view-provider.ts` bridges: `webview-settings-bridge.ts`, `webview-tool-stream.ts` (one PR per seam, #341 style) — **done:** `src/ui/webview-settings-bridge.ts`, `src/ui/webview-tool-stream.ts` |
| W.3 | Ensure secrets never cross `postMessage` (regression test already in onboarding/settings tests — extend) — **done:** `postmessage-secrets-regression.test.ts` (registry, provider status, operational status, tool stream) |

### W-PARITY — CLI vs IDE (shared Rust brain)

| Step | Action |
|------|--------|
| P.1 | Document **supported** feature matrix: Rust CLI vs VS Code extension ([USER_GUIDE.md](../USER_GUIDE.md) table) — **done** |
| P.2 | JSONL/RPC contract version in `cli-rs/src/rpc.rs` + `docs/SDK.md`; breaking change policy — **done:** `test/fixtures/rpc/rpc-contract-v1.json` + `rpc-contract-parity` tests |
| P.3 | Extension `AgentController` delegates turn execution to bundled `champ --rpc` — `champ.experimental.rustAgent` default **on** after W-VERIFY V.1 (**MR-2**, [DECISION_MAXIMUM_RUST.md](DECISION_MAXIMUM_RUST.md)) — **shipped:** `RpcAgentAdapter`, `ChampRpcProcess` |
| P.4 | Parity suite: same golden turns for CLI TUI, headless RPC, and extension-backed RPC (latency + tool traces) — **in progress:** fixture + TS contract test + `golden_turn_rpc.rs` + `golden-turn-rpc-extension.integration.test.ts` (latency traces TBD) |

### W-RUST-EXT — Extension host minimization

**Goal:** Speed/efficiency via one native agent runtime; TS only for VS Code API + webview `postMessage`.

| Step | Action |
|------|--------|
| E.1 | Bundle platform `champ` binary in VSIX (existing release triples); health-check on activation — **in progress:** `stage-vsix-champ-binaries.sh`, `bin/champ-<triple>` in release VSIX, `resolve-champ-binary.ts` + `probeChampBinary` |
| E.2 | Replace in-process TS agent loop with RPC client (`src/agent/` → thin adapter); legacy TS loop opt-in via `champ.experimental.rustAgent: false` — **shipped (default on):** `RpcAgentAdapter` ([#619](https://github.com/hellodk/champ/pull/619)) |
| E.3 | Route index rebuild / heavy tool execution through Rust where duplicated today — **MR-3 done:** [#617](https://github.com/hellodk/champ/pull/617) (`native-index.ts`, Rust LSP/MCP when `rustAgent` owns RPC) |
| E.4 | LOC budget on `src/ui/chat-view-provider.ts` + agent glue; delete dead TS paths when RPC default — **MR-4** (`mr4-loc-budget.test.ts`) |

**Decision gate:** Joint review checklist in [DECISION_MAXIMUM_RUST.md](DECISION_MAXIMUM_RUST.md) §7 — **Accepted**; MR-2 default-on shipped after W-VERIFY V.1.

---

## 9. W-DOCS — README and doc set refresh (1–2 PRs, after gates, ongoing)

### README.md (required sections)

| Section | Change |
|---------|--------|
| Opening | One-sentence positioning: **local-first, security-visible agent**; self-hosted, not a drop-in clone of another vendor’s agent |
| **Comparison** (new, short) | 5-row table: Terminal polish / IDE polish / Approvals / Local LLM / Complexity — honest scores (from review) |
| **Install** | Rust-only path first; `champ-ts` moved to “Removed in v3” callout box during Phase B |
| **Quickstart** | Exactly 3 steps: install → `champ setup` → `champ --tui` or VS Code VSIX |
| **Legacy TypeScript** | Rename → **“Migration from champ-ts (pre-v3)”** with removal date |
| **Development** | Clarify: Node required **only** for extension/webpack, not for end-user CLI |
| **Production readiness** | Short “Who should use this” matching review verdict (pilot vs enterprise) |

### Cross-doc sync (same PR or follow-up)

| File | Update |
|------|--------|
| [docs/INSTALL.md](../INSTALL.md) | Match install.sh behavior after I.1 |
| [docs/RUST_CLI_USAGE.md](../RUST_CLI_USAGE.md) | Remove TS delegate section when I.8 lands |
| [cli-rs/README.md](../../cli-rs/README.md) | Index rebuild native-only |
| [docs/README.md](../README.md) | Link this plan under Planning & Verification |
| `test/unit/docs/readme-comprehensive.test.ts` | Assert new sections + no forbidden stale strings (`rebuild via champ-ts`) |

**Acceptance:** Docs build tests green; new contributor can choose CLI **or** extension without reading DEPRECATE_TS_CLI.

---

## 10. Suggested PR sequence

| Order | PR / issue | Closes / advances | Status |
|-------|------------|-------------------|--------|
| 1 | #523 — CI + LSP/turn-state fixes | W-GATE | **Merged** |
| 2 | — Windows + macOS x64 release artifacts | W-GATE G.4 | **Merged** ([#534](https://github.com/hellodk/champ/pull/534) + [#533](https://github.com/hellodk/champ/pull/533)); `install.sh` detects `x86_64-pc-windows-msvc` on Git Bash |
| 3 | #524 — Rust no-delegate gates + install deprecation | W-RUST R.1 (partial R.2) | **Merged** |
| 4 | [#526](https://github.com/hellodk/champ/issues/526) — Ratatui chat + approvals P0 | W-RAT T.2–T.3 | **Closed** — W-VERIFY V.1 automated gate ([sign-off](W-VERIFY_V1_ENGINEER_SIGNOFF_2026-12-25.md)) |
| 5 | #526 — Ratatui sessions + models | W-RAT T.4 | **Closed** — `worker-sessions-v1.json` + `worker-models-v1.json` in shared fixture harness |
| 6 | #524 — README comparison + quickstart + tests | W-DOCS · [#528](https://github.com/hellodk/champ/issues/528) | **Merged** |
| 7 | W-WV — `main.js` shrink + provider extraction | W-WV W.1–W.3 | **Done** — [#592](https://github.com/hellodk/champ/pull/592) shrink; [#621](https://github.com/hellodk/champ/pull/621) retires `static/main.js` ([#600](https://github.com/hellodk/champ/issues/600)) |
| 8 | W-VERIFY V.1 manual QA sign-off | W-VERIFY | **Done** — automated gate [2026-12-25](W-VERIFY_V1_ENGINEER_SIGNOFF_2026-12-25.md); `pnpm run w-verify:v1-live` ([#621](https://github.com/hellodk/champ/pull/621)) |
| 9 | `v2.23.x` — deprecation warnings | W-NPM Phase A | **Superseded** — v3.0.0 shipped ([#621](https://github.com/hellodk/champ/pull/621)); v2.23 notice sweep not required |
| 10 | [#525](https://github.com/hellodk/champ/issues/525) — remove `ts_delegate`, Ink, npm CLI (`v3.0`) | W-INK + W-NPM Phase B | **Done** — v3.0.0 metadata-only npm ([#621](https://github.com/hellodk/champ/pull/621)) |
| 11 | Extension Rust RPC default (MR-2) | W-RUST-EXT · W-PARITY P.3 | **Shipped** — `champ.experimental.rustAgent` default `true` after W-VERIFY V.1 |

Keep PRs &lt; ~400 lines of meaningful diff where possible ([IMPLEMENTATION_PLAN.md](../IMPLEMENTATION_PLAN.md) policy).

---

## 11. Milestones and version tags

| Tag | Milestone | User-visible |
|-----|-----------|--------------|
| **v2.22.x** | W-GATE green | **Shipped** — v2.22.2 + P0 release triples |
| **v2.23.x** | Deprecation | `champ-ts` warns; Ratatui default solid |
| **v3.0.0** | TS CLI removed | Single `champ` binary + VSIX; README v3 |
| **v2.24+ / v3.x** (TBD) | Maximum Rust extension | Bundled RPC agent default-on; TS agent loop removed — **accepted**; target v3.x after MR-1 |

---

## 12. Verification commands (every PR)

```bash
cd cli-rs && cargo test -- --test-threads=1
pnpm run lint && pnpm run check-types && pnpm run build:webview
pnpm run test:unit && pnpm run test:integration
CHAMP_INSTALL_TS=0 ./scripts/install-from-git.sh   # or install.sh smoke
champ doctor && champ index --status
```

Before **v3.0.0**:

```bash
command -v champ-ts && test $? -ne 0   # must fail on clean PATH
rg 'CHAMP_USE_TS_CLI' README.md docs/INSTALL.md docs/USER_GUIDE.md
```

---

## 13. GitHub epics (issue ↔ roadmap ID)

Run `scripts/create-ts-sunset-roadmap-github-issues.sh --apply` after plan edits (idempotent; matches `<!-- champ-roadmap-id: … -->`). W-WV follow-ups: `scripts/create-w-wv-pending-github-issues.sh --apply` or `scripts/create-w-wv-pending-github-issues.curl --apply` (`GITHUB_TOKEN`).

| GitHub | Roadmap ID | Epic title |
|--------|------------|------------|
| [#525](https://github.com/hellodk/champ/issues/525) | `ts-cli-sunset-v3` | Sunset champ-ts and Ink TUI for v3.0 |
| [#526](https://github.com/hellodk/champ/issues/526) | `ratatui-p0-parity` | Ratatui P0 screen parity (chat, approvals, sessions) |
| [#527](https://github.com/hellodk/champ/issues/527) | `rust-zero-delegate` | Remove ts_delegate; rust-only integration gate |
| [#528](https://github.com/hellodk/champ/issues/528) | `readme-ga-positioning` | README comparison, quickstart, sunset copy |

Link each PR to an epic in the description; keep [IMPLEMENTATION_PLAN.md](../IMPLEMENTATION_PLAN.md) §4 in sync when status changes.

Production UX milestone issues (#336–#341, …) remain separate — use `scripts/create-production-ux-github-issues.sh`.

---

## 14. Definition of done (program level)

- [x] **G1:** No published user path requires `node`, `champ-ts`, or Ink — v3.0.0 npm metadata-only; `install.sh` rejects legacy TS install ([#525](https://github.com/hellodk/champ/issues/525) / [#621](https://github.com/hellodk/champ/pull/621)); Ink remains dev-only in local `dist/cli.js`.
- [x] **G2:** Single default TUI (Ratatui), webview shell thinned, CLI↔IDE documented — #524 + W-WV W.1–W.3 + [#526](https://github.com/hellodk/champ/issues/526) closed (W-VERIFY V.1).
- [x] **G4:** Maximum Rust — extension turn execution defaults to bundled `champ --rpc` (MR-2/MR-3); MR-4 LOC budgets in CI; legacy TS agent loop only when `champ.experimental.rustAgent: false` ([#337](https://github.com/hellodk/champ/issues/337) closed, [#600](https://github.com/hellodk/champ/issues/600) closed).
- [x] **G3:** README is the single entrypoint with honest category comparison and v3 migration notes ([#528](https://github.com/hellodk/champ/issues/528) / #524).
- [x] [DEPRECATE_TS_CLI.md](../DEPRECATE_TS_CLI.md) points here for Phase 5+; [IMPLEMENTATION_PLAN.md](../IMPLEMENTATION_PLAN.md) §4 records epic + workstream status.
