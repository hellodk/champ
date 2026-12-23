# W-VERIFY V.1 — Ratatui terminal QA (manual)

**Gate:** Sign off before closing [#526](https://github.com/hellodk/champ/issues/526).  
**Install:** Rust-only — `CHAMP_INSTALL_TS=0` curl `install.sh` or release asset; no `champ-ts` on PATH.  
**CI automation:** `cargo test --test tui_shared_fixture worker_turn_v1_survives_wverify_terminal_matrix --features tui` covers cols/rows **60×20, 80×28, 100×40, 140×40** for `worker-turn-v1.json`.

## Matrix (mark pass/fail/date)

| Cols → / Rows ↓ | 60 | 80 | 100 | 140 |
|-----------------|----|----|-----|-----|
| 20 | | | | |
| 28 | | | | |
| 40 | | | | |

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
| Engineer | CI automation | 2026-12-23 | Terminal matrix + worker fixtures in `tui_shared_fixture.rs`; interactive sign-off still optional |
| Product | | | |

Store completed copy under `local-plans/` (gitignored) if needed; link issue #526 when closing.