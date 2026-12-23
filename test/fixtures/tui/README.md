# TUI / JSONL shared fixtures

Canonical scenarios for **W-RAT T.2**: one file, two harnesses.

| File | Consumers |
|------|-----------|
| `worker-turn-v1.json` | Tool card + turn completion |
| `worker-approval-v1.json` | Approval modal + diff preview (T.3) |

**Consumers:** `cli-rs/tests/tui_shared_fixture.rs`, `test/unit/fixtures/tui-worker-jsonl-parity.test.ts`

**Adding a scenario:** extend `worker` and `jsonl` arrays with matching semantics; keep `render_assertions.contains` aligned with strings visible in the Ratatui frame.