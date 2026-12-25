# RPC SDK

`src/sdk/index.ts` is the public client for `champ --rpc`. It owns id
correlation, error mapping and version negotiation; consumers do not parse
the wire format.

Protocol version: **1** (`SDK_PROTOCOL_VERSION`, from `RPC_PROTOCOL_VERSION`
in `src/cli/rpc.ts`). The server advertises it in the `get_state` result.
`getState()` rejects with `RpcError.code === "protocol_mismatch"` if it does
not match.

### Breaking-change policy (MR-1 / W-PARITY P.2)

- Bump `RPC_PROTOCOL_VERSION` only when a wire break is unavoidable (removed
  methods, renamed fields, semantic changes clients cannot ignore).
- Additive changes (new optional params, new notification types, new methods)
  stay on the current version.
- Release notes and this doc must list the bump; extension `ChampClient` and
  Rust `cli-rs/src/rpc.rs` constants must stay in sync (see
  `rpc_protocol_version_matches_ts`).

## Transport

- Request line in: `{ id, method, params }`.
- Response line out: `{ id, ok: true, result }` or
  `{ id, ok: false, error: { code, message } }`.
- Notification line out: `{ method, params }`.

## Methods

| Method | Params | Result |
|--------|--------|--------|
| `prompt` | `{ text }` | `{ text, status, aborted, error? }` |
| `abort` | — | `{ aborted }` |
| `get_state` | — | `{ protocol, busy, aborting, ... }` |
| `get_session` | — | session object |
| `set_model` | `{ model, provider? }` | applied model |
| `set_mode` | `{ mode }` | `{ mode }` |
| `approve_tool` | `{ token (required, exact string from `tool_approval_required`), approved }` | `{ approved }` |
| `list_tools` | — | `{ tools: [{ name, description? }] }` |

## Notifications

| Method | Params | When |
|--------|--------|------|
| `message.delta` | `{ text }` | Streaming assistant text |
| `tool.started` / `tool.completed` / `tool.failed` | tool id, name, … | Tool lifecycle |
| `approval.required` / `tool_approval_required` | `{ token, tool, args, preview?, … }` | Supervised approval gate; `token` is mandatory when calling `approve_tool` |
| `error` | `{ message }` | Non-fatal turn error surfaced to UI |
| `turn.done` | `{ id?, status, error? }` | Terminal failure notification (Rust + TS on internal errors); success is indicated by the `prompt` response |

## Error codes

`invalid_params`, `unknown_method`, `busy`, `no_pending_approval`,
`internal_error`, `protocol_mismatch` (the last is client-side).

## Usage

```ts
import { ChampClient } from "./src/sdk/index";

const client = new ChampClient({
  write: (line) => child.stdin.write(line),
  onNotification: (n) => console.log(n.method, n.params),
});
child.stdout.on("data", (chunk) => {
  for (const line of chunk.toString().split("\n")) client.handleLine(line);
});
const state = await client.getState(); // validates protocol
const answer = await client.prompt("hello");
```

`handleLine` ignores blank lines, ignores late/duplicate responses, and
routes malformed lines to `onMalformedResponse` instead of throwing.
