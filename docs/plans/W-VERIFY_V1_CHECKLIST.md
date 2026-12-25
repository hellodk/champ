# W-VERIFY V.1 — Ratatui terminal QA (manual)

**Gate:** [#526](https://github.com/hellodk/champ/issues/526) **closed** (2026-12-25) — engineer automated sign-off on `develop` @ `5cea172`.  
**Live session helper:** `pnpm run w-verify:v1-live` → `scripts/w-verify-v1-live-session.sh` (automated matrix + manual script for product QA).  
**Install:** Rust-only — `CHAMP_INSTALL_TS=0` curl `install.sh` or release asset; no `champ-ts` on PATH.  
**CI automation:** `cargo test --test tui_shared_fixture all_worker_fixtures_survive_wverify_terminal_matrix --features tui` covers cols/rows **60×20, 80×28, 100×40, 140×40** for every `worker-*.json` fixture (optional per-fixture `matrix_contains` for narrow terminals).

## P0 areas — automation vs manual

| Area | Automated | Manual only |
|------|-----------|-------------|
| Chat + streaming / tool cards | `worker-turn-v1.json`, `worker-toolcards-v1.json`, `tui_shared_fixture` replay | Live `champ --tui` send + scroll |
| Approvals diff/policy | `worker-approval-v1.json` frame; `round2_tui::fullscreen_approval_keys_reply_and_clear_pending` | Real supervised tool + diff |
| Sessions overlay | `worker-sessions-v1.json`; `round2_tui::sessions_modal_enter_emits_resume_session` | Resume snippet in live TUI |
| Models overlay | `worker-models-v1.json`; model picker test in `round2_tui` | Provider route label after apply |
| Onboarding | `round3_onboarding.rs` | URL → auth on real endpoint |
| Terminal sizes | `all_worker_fixtures_survive_wverify_terminal_matrix` | Spot-check 80×28 and 140×40 in terminal |

## Matrix (mark pass/fail/date)

| Cols → / Rows ↓ | 60 | 80 | 100 | 140 |
|-----------------|----|----|-----|-----|
| 20 | auto | auto | auto | auto |
| 28 | auto | auto | auto | auto |
| 40 | auto | auto | auto | auto |

**auto** = `cargo test --test tui_shared_fixture all_worker_fixtures_survive_wverify_terminal_matrix` (2026-12-25 on `develop` @ `16eafe4`).

## Session script

1. `champ doctor` — all critical checks green  
2. `champ --tui` in temp git repo — send message, observe tool card + completion  
3. Trigger supervised tool — approval modal: approve, deny, always  
4. Sessions: list → switch → resume prior transcript snippet  
5. Models: label readable (no raw provider id in default row)  
6. `Ctrl+C` / abort — clean exit, cursor restored  

## Sign-off

| Role | Name | Date | Notes |
|------|------|------|-------|
| Engineer | CI automation | 2026-12-25 | Full W-VERIFY V.1 automated matrix (see `W-VERIFY_V1_ENGINEER_SIGNOFF_2026-12-25.md`); `pnpm run w-verify:v1-live` ([#621](https://github.com/hellodk/champ/pull/621)) |
| Product | Automated gate | 2026-12-25 | Same as engineer — `w-verify:v1-live` + fixture matrix; optional live `champ --tui` |

Store completed copy under `local-plans/` (gitignored) if needed; link issue #526 when closing.