# Engineering Plans, ADRs & Benchmarks

Active design records, roadmaps, verification checklists, and benchmark baselines. User-facing guides live in **[../README.md](../README.md)**.

## Active Plans & Architecture Decisions

| Document | Covers |
|---|---|
| [Engineering Roadmap](../IMPLEMENTATION_PLAN.md) | CI baseline, epic/workstream status (§4), acceptance criteria policy |
| [Decision: Maximum Rust](DECISION_MAXIMUM_RUST.md) | Accepted ADR: TUI and VS Code extension share one native Rust agent via RPC |
| [Max-Rust Structure Plan](MAX_RUST_STRUCTURE_PLAN.md) | Deferred structure plan for `src/` and `cli-rs/src/` |
| [TS Sunset + UX + README](TS_SUNSET_UX_README_PLAN.md) | Execution plan for `champ-ts` removal (v3), Ratatui-only TUI, webview shrink, README positioning |
| [Local-First Gaps](LOCAL_FIRST_GAPS_IMPLEMENTATION.md) | Competitive gaps (index rebuild, doc alignment, narrow provider SKU) |
| [Native Terminal Agent](NATIVE_TERMINAL_AGENT_PLAN.md) | Terminal daily-driver plan: permissions UX, Ratatui parity, setup, release matrix |
| [Rust CLI Post-Deprecation](RUST_CLI_POST_DEPRECATION_PLAN.md) | Native index, LSP, provider wizard, Rust TUI parity |
| [Coding Intelligence Platform](CODING_INTELLIGENCE_PLATFORM_PLAN.md) | Multi-surface intelligence architecture plan |

## Verification Checklists & Benchmarks

| Document | Covers |
|---|---|
| [LSP Benchmark Baseline](LSP_BENCHMARK_BASELINE.md) | Workspace discovery benchmark baseline (`10`/`100`/`1000` files) |
| [Ratatui P0 Inventory](RATATUI_P0_INVENTORY.md) | Ink → Ratatui screen map for `#526` |
| [W-VERIFY V.1 Checklist](W-VERIFY_V1_CHECKLIST.md) | Terminal QA matrix (`pnpm run w-verify:v1-live`) |
| [W-VERIFY V.1 Signoff Template](W-VERIFY_V1_SIGNOFF.md) | Reusable sign-off template for verification runs |

---

## Historical & Dated Records

Kept in place where referenced by scripts, tests, or prior PR links:

- [Production UX & Parity Plan](../PRODUCTION_UX_IMPLEMENTATION_PLAN.md) — Ink TUI + webview issues `#336`–`#341`, `#356`–`#361`
- [Reliability & Security Plan (2026-11-30)](../implementation-plan-2026-11-30.md) — P0/P1 defect inventory and test gates
- [W-VERIFY V.1 Engineer Signoff (2026-12-25)](W-VERIFY_V1_ENGINEER_SIGNOFF_2026-12-25.md) — Automated gate sign-off record

Archived records live in [../archive/](../archive/).
