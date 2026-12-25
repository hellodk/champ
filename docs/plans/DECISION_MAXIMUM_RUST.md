# Decision record — Maximum Rust (TUI + VS Code extension)

| Field | Value |
|-------|--------|
| **ID** | `decision-maximum-rust` |
| **Date proposed** | 2026-12-24 |
| **Proposer** | Product owner (IDE + TUI) |
| **Status** | **Accepted** (2026-12-24) |
| **Master plan** | [TS_SUNSET_UX_README_PLAN.md](TS_SUNSET_UX_README_PLAN.md) (workstream **W-PARITY** + **W-RUST-EXT**) |

---

## 1. Statement

Adopt **maximum practical Rust** across **both**:

1. **Terminal** — Ratatui TUI and headless `champ` (already the default north star).
2. **VS Code extension** — agent loop, tools, indexing hot paths, and policy execution should run in the **same Rust binary** the CLI uses; TypeScript remains only where the VS Code platform requires it.

**Primary motivation:** improve **speed and efficiency** (single native agent runtime, less duplicate work per turn, smaller hot path in Node).

This **supersedes** the prior “extension stays TypeScript for the agent loop indefinitely” posture documented in early sunset drafts. It does **not** claim a 100% Rust VSIX with zero Node — see boundaries below.

---

## 2. Boundaries (non-negotiable platform facts)

| Layer | Maximum Rust means | Cannot be pure Rust |
|-------|--------------------|---------------------|
| Extension host | Thin **glue**: activation, `vscode.*` registration, webview `postMessage`, secrets, diff/Chat API | Official Extension Host is Node; `vscode` API is JS/TS |
| Webview sidebar | Keep Preact/HTML/CSS; optional WASM for isolated compute only | Webview is a browser sandbox |
| Agent + tools + policy + index mutate | **Rust** via bundled `champ` + stable RPC (`cli-rs/src/rpc.rs`) | — |
| TUI | **Rust** Ratatui only; retire Ink/`champ-ts` on user paths | — |

---

## 3. Target architecture (review artifact)

```mermaid
flowchart LR
  subgraph ide [VS Code]
    TS[Thin extension host TS]
    WV[Webview Preact/JS]
    TS -->|postMessage| WV
    TS -->|stdio/JSON-RPC| RUST
  end
  subgraph native [Bundled champ binary]
    RUST[Agent loop tools policy index MCP]
    TUI[Ratatui optional]
    RUST --- TUI
  end
  CLI[Terminal champ] --> RUST
```

**Invariant:** One **authoritative** agent implementation in `cli-rs/`; extension and TUI are **clients**, not second runtimes.

---

## 4. Phased delivery

| Phase | Scope | Exit criteria |
|-------|--------|---------------|
| **MR-0** | Ratatui P0 + zero `champ-ts` on CLI paths ([#526](https://github.com/hellodk/champ/issues/526), [#525](https://github.com/hellodk/champ/issues/525)) | **Done** — W-VERIFY V.1; v3.0.0 removes published `champ-ts` ([#621](https://github.com/hellodk/champ/pull/621)) |
| **MR-1** | RPC contract freeze + parity tests (W-PARITY P.2) | **Done** — v1 fixture + TS/Rust parity tests + SDK breaking-change policy; Rust `champ --rpc` emits `turn.done` on terminal agent failures (TS parity) |
| **MR-2** | Extension delegates **turn execution** to `champ --rpc` behind `champ.experimental.rustAgent` (W-PARITY P.3 → promoted default) | **Shipped (default on)** — `RpcAgentAdapter`, multi-session `load_session` / `hydrate_transcript`, webview history sync; `champ.experimental.rustAgent` defaults `true` after W-VERIFY V.1 |
| **MR-3** | Move extension-only hot paths: index rebuild trigger, LSP-bridge tools, MCP process spawn — **orchestration in TS, execution in Rust** | **Done** ([#617](https://github.com/hellodk/champ/pull/617)) — `champ index` routing; with `rustAgent`, extension skips TS MCP spawn (`list_mcp`), releases TS LSP pool and surfaces `list_lsp` |
| **MR-4** | Shrink TS surface: minimal `extension.ts`, split providers to glue; webview stays thin shell ([#337](https://github.com/hellodk/champ/issues/337) / [#600](https://github.com/hellodk/champ/issues/600)) | **Guardrails shipped** — `mr4-loc-budget.test.ts` in CI; **#600 closed** ([#621](https://github.com/hellodk/champ/pull/621)); further glue extraction is incremental |

Phases MR-2+ are **new scope** relative to v3 “TS CLI removal only.”

---

## 5. Success metrics

| Metric | Direction |
|--------|-----------|
| Time to first token (extension chat) | Decrease vs TS-only loop (p50/p95 on fixed fixture) |
| CPU during long tool streams | Lower Node main-thread utilization |
| Binary / VSIX size | Accept modest increase for bundled `champ`; track in release notes |
| Parity | Existing contract + integration tests green; no feature regression vs matrix in [USER_GUIDE.md](../USER_GUIDE.md) |
| Contributor story | “Change agent behavior in `cli-rs/` once” documented |

---

## 6. Risks and mitigations

| Risk | Mitigation |
|------|------------|
| Subprocess latency on Windows | MR-2 spike measures cold/warm RPC; optional long-lived `champ agent --rpc-server` child |
| RPC drift CLI vs extension | MR-1 contract version + shared JSON schemas |
| Debugging harder across process boundary | Structured logs, trace IDs on each turn; `champ doctor --rpc` |
| Scope creep (“rewrite all of `src/`”) | MR-4 LOC budgets; explicit glue-only allowlist |

---

## 7. Joint review checklist

Joint review closed 2026-12-24:

- [x] **Accept** thin TS host + bundled Rust brain (vs status quo dual TS/Rust loops).
- [x] **Accept** webview remains JS/Preact (not a Ratatui port).
- [x] **Prioritize** MR phases: finish **MR-0** (Ratatui P0 + W-RAT) before promoting **MR-2** rust agent default.
- [x] **Timeline:** rust agent default target **v3.x** after MR-1 contract freeze; spike in v2.30.x.
- [x] **Fallback:** if RPC subprocess fails, surface error card in webview; no silent TS agent loop fallback once MR-2 ships.
- [x] **Tracking:** workstream **W-RUST-EXT** in [TS_SUNSET_UX_README_PLAN.md](TS_SUNSET_UX_README_PLAN.md).

**Review outcome:** **Accepted**

---

## 8. References

- [TS_SUNSET_UX_README_PLAN.md](TS_SUNSET_UX_README_PLAN.md) — §1 goals, W-PARITY, W-RUST-EXT
- [RUST_CLI_POST_DEPRECATION_PLAN.md](RUST_CLI_POST_DEPRECATION_PLAN.md) — Workstream G (extension)
- [USER_GUIDE.md](../USER_GUIDE.md) — capability matrix