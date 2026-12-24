# W-VERIFY V.1 — Ratatui P0 manual sign-off (#526)

Use before closing [#526](https://github.com/hellodk/champ/issues/526). Automated coverage: `cli-rs/tests/tui_shared_fixture.rs` (`worker-*.json` matrix).

| Area | Check |
|------|--------|
| Chat + streaming | Send prompt; deltas and tool cards render; scroll/jump-to-latest stable |
| Approvals | Supervised write shows diff/policy; approve/deny updates state |
| Sessions overlay | Open sessions modal; rows match labels; switch session |
| Models overlay | Model picker lists endpoints; selection updates route label |
| Onboarding | URL → auth → close; Esc steps back on auth screen |
| Terminal sizes | Spot-check 80×28 and 140×40 (matrix needles in fixtures) |

**Sign-off:** date, host OS, `champ --version`, notes.