# TUI / JSONL shared fixtures

Canonical scenarios for **W-RAT T.2**: one file, two harnesses.

| File | Consumers |
|------|-----------|
| `worker-turn-v1.json` | Tool card + turn completion |
| `worker-approval-v1.json` | Approval modal + diff preview (T.3) |
| `worker-toolcards-v1.json` | SEARCH / SHELL / GIT tool cards (T.4) |
| `worker-sessions-v1.json` | Sessions overlay (P0) |
| `worker-models-v1.json` | Model picker overlay (P0) |
| `tool-family-labels-v1.json` | Ink `categorizeTool` ↔ Ratatui `family_label` (T.4) |

**Consumers:** `cli-rs/tests/tui_shared_fixture.rs`, `test/unit/fixtures/tui-worker-jsonl-parity.test.ts`, `test/unit/fixtures/tool-family-labels-parity.test.ts`

**Adding a scenario:** extend `worker` and `jsonl` arrays with matching semantics; keep `render_assertions.contains` aligned with strings visible in the Ratatui frame.