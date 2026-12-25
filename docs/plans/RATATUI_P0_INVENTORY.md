# Ratatui P0 screen inventory (T.1)

**Epic:** [#526](https://github.com/hellodk/champ/issues/526) `ratatui-p0-parity`  
**Ink reference:** `src/tui/screens/*`  
**Rust TUI:** `cli-rs/src/tui/`, `cli-rs/src/tui_app.rs`

| P0 screen | Ink reference | Rust surface | Parity status |
|-----------|---------------|--------------|---------------|
| Chat + tool cards | `chat.tsx`, `tool-activity-card.tsx`, `transcript-line.tsx` | `tool_cards.rs`, `render.rs`, `worker.rs` | **Largely covered** — shared `worker-toolcards-v1.json` + `tool-family-labels-v1.json` (T.4) |
| Approvals | `approval.tsx` | `approval_ui.rs`, `components/diff_view.rs` | **Largely covered** — modal diff/policy/hints via T.3 + `worker-approval-v1.json` |
| Sessions | (chat-controller, secondary) | `state.rs`, `events.rs` | **Partial** — `worker-sessions-v1.json` overlay fixture + `round2_*` |
| Models / route | `models.tsx` | provider display in TUI state | **Partial** — `worker-models-v1.json` shared fixture |
| Settings (behavior) | `settings.tsx` | onboarding/settings panes | **Partial** — see `round3_onboarding.rs` |
| Onboarding | `onboarding.tsx` | `round3_onboarding.rs`, `tui_app.rs` | **Largely covered** |

**P1 (defer):** `agents.tsx`, `diagnostics.tsx`, `context-rail.tsx`

**Verification:** `cli-rs/tests/tui_shared_fixture.rs` (`replays_all_worker_fixtures_on_ratatui`, `all_worker_fixtures_survive_wverify_terminal_matrix`), `round2_tui.rs`, `round3_tui_v8.rs`, optional manual matrix [W-VERIFY_V1_CHECKLIST.md](W-VERIFY_V1_CHECKLIST.md).

**Done when:** Ink paths undocumented in README primary flow; `champ --tui` never spawns Node ([#526](https://github.com/hellodk/champ/issues/526) acceptance).