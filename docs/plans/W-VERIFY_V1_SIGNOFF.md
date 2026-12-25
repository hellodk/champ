# W-VERIFY V.1 sign-off record (template)

Copy this file to `local-plans/W-VERIFY_V1_SIGNOFF-<date>.md` when closing [#526](https://github.com/hellodk/champ/issues/526).

## Run metadata

| Field | Value |
|-------|--------|
| Date | |
| Host OS | |
| `champ --version` | |
| Git ref / PR | |
| Install path | `CHAMP_INSTALL_TS=0` via `install.sh` or release asset |

## Automated checks (required)

| Check | Command / CI | Result |
|-------|----------------|--------|
| Terminal size matrix | `cargo test --test tui_shared_fixture all_worker_fixtures_survive_wverify_terminal_matrix --features tui` | |
| Worker fixture replay | `cargo test --test tui_shared_fixture replays_all_worker_fixtures_on_ratatui --features tui` | |
| Onboarding keys | `cargo test --test round3_onboarding --features tui` | |
| Approval / session keys | `cargo test --test round2_tui fullscreen_approval_keys_reply_and_clear_pending sessions_modal_enter_emits_resume_session --features tui` | |

## Manual session script (optional but recommended)

See [W-VERIFY_V1_CHECKLIST.md](W-VERIFY_V1_CHECKLIST.md) §Session script. Mark pass/fail:

- [ ] Live `champ --tui` chat + tool card
- [ ] Supervised approval (approve / deny / always)
- [ ] Session switch with transcript snippet
- [ ] Models row readable
- [ ] Clean abort / exit

## Decision

- [ ] **Close #526** — P0 Ratatui parity accepted for GA gate
- Notes:

| Role | Name | Date |
|------|------|------|
| Engineer | | |
| Product | | |