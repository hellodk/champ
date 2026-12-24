# RPC shared contract fixtures

Canonical wire contract for **W-PARITY P.2** / **MR-1**: one JSON file, two runtimes.

| File | Purpose |
|------|---------|
| `rpc-contract-v1.json` | Protocol version, SDK methods/notifications, Rust extension surface, error codes |

**Consumers:** `cli-rs/tests/rpc_contract_fixture.rs`, `test/unit/fixtures/rpc-contract-parity.test.ts`

**Version bumps:** update `protocol_version` here, `RPC_PROTOCOL_VERSION` in `cli-rs/src/rpc.rs` and `src/cli/rpc.ts`, and `docs/SDK.md` together.