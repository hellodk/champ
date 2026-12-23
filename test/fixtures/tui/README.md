# TUI / JSONL shared fixtures

Canonical scenarios for **W-RAT T.2**: one file, two harnesses.

| File | Consumers |
|------|-----------|
| `worker-turn-v1.json` | `cli-rs/tests/tui_shared_fixture.rs` (Ratatui `TestBackend`), `test/unit/fixtures/tui-worker-jsonl-parity.test.ts` (JSONL + shape parity) |

**Adding a scenario:** extend `worker` and `jsonl` arrays with matching semantics; keep `render_assertions.contains` aligned with strings visible in the Ratatui frame.