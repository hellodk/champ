import { describe, expect, it } from "vitest";
import { readFileSync } from "node:fs";
import { resolve } from "node:path";

const root = resolve(process.cwd());

describe("Rust CLI Phase 2 parity (docs)", () => {
  it("deprecation plan marks MCP, RPC, and audit complete", () => {
    const plan = readFileSync(
      resolve(root, "docs/DEPRECATE_TS_CLI.md"),
      "utf8",
    );
    expect(plan).toMatch(/MCP client.*done/i);
    expect(plan).toMatch(/audit\.jsonl/);
    expect(plan).toMatch(/rpc\.rs.*done/i);
    expect(plan).not.toMatch(/set_model\/set_mode yet/i);
  });

  it("documents native MCP and full RPC in the rust tree", () => {
    const mcp = readFileSync(resolve(root, "cli-rs/src/mcp_client.rs"), "utf8");
    const rpc = readFileSync(resolve(root, "cli-rs/src/rpc.rs"), "utf8");
    expect(mcp).toMatch(/validate_sse_gateway_url/);
    expect(rpc).toMatch(/set_model/);
    expect(rpc).toMatch(/get_session/);
    expect(rpc).toMatch(/set_mode/);
  });
});
