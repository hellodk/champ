# W-VERIFY V.1 engineer sign-off (automated gate)

Engineer sign-off for closing [#526](https://github.com/hellodk/champ/issues/526). Interactive session script in [W-VERIFY_V1_CHECKLIST.md](W-VERIFY_V1_CHECKLIST.md) remains optional.

## Run metadata

| Field | Value |
|-------|--------|
| Date | 2026-12-25 |
| Host OS | linux |
| `champ --version` | 2.30.5 |
| Git ref | `develop` @ `16eafe4` (includes #617 MR-3 LSP bridge) |
| Install path | dev tree (`cli-rs/target/release/champ`) |

## Automated checks (required)

| Check | Command / CI | Result |
|-------|----------------|--------|
| Terminal size matrix | `cargo test --test tui_shared_fixture all_worker_fixtures_survive_wverify_terminal_matrix --features tui` | **pass** |
| Worker fixture replay | `cargo test --test tui_shared_fixture replays_all_worker_fixtures_on_ratatui --features tui` | **pass** |
| Onboarding keys | `cargo test --test round3_onboarding --features tui` | **pass** (3/3) |
| Approval / session keys | `cargo test --test round2_tui fullscreen_approval_keys_reply_and_clear_pending sessions_modal_enter_emits_resume_session --features tui` | **pass** (2/2) |

## Manual session script

Optional per checklist — not run in this sign-off.

## Decision

- **Close #526** — P0 Ratatui parity accepted on automated matrix + fixture replay (MR-2 default-on unblocked for extension RPC).

| Role | Name | Date |
|------|------|------|
| Engineer | Agent automation | 2026-12-25 |